//! 宿主工具目录的可移植注册边缘；执行仍走 Tools 的完整受管链。
pub use super::tool_session::{ToolSession, ToolSessionClient};
use crate::{
    Registration, Result, Tool, ToolContext, ToolOutput, ToolSpec, Tools,
};
use composition_compat::{
    ComponentValue, LocalFuture, component_interface,
    portable::{CallContext, CallEffect, ServiceRef},
};
use std::{cell::RefCell, rc::Rc};
use tokio_util::sync::CancellationToken;

/// 模块工具处理器签名；调用输入及图片输出保留已知类型。
pub type Handler = Rc<
    dyn Fn(
        CallContext,
        crate::components::tool::Invocation,
        ServiceRef<ToolControl>,
    ) -> LocalFuture<Result<ToolOutput>>,
>;

/// 模块在自身 CallContext 中发布的真实业务执行对象。
pub struct ToolCallback {
    handler: Handler,
}
impl ToolCallback {
    /// 用真实业务处理器构建回调，发布权仍由调用上下文控制。
    pub fn new(handler: Handler) -> Self {
        Self { handler }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_tool_callback",
    version = 1,
    portable
)]
impl ToolCallback {
    /// 执行冻结的真实调用；结果沿原 ToolOutput 协议返回。
    pub async fn execute(
        &self,
        context: CallContext,
        input: crate::components::tool::Invocation,
        control: ServiceRef<ToolControl>,
    ) -> composition_compat::Result<Result<ToolOutput>> {
        Ok((self.handler)(context, input, control).await)
    }
}

/// 单次真实调用的进度、取消与结束信号，没有目录或管理权。
pub struct ToolControl {
    context: ToolContext,
    finished: CancellationToken,
}
#[component_interface(
    namespace = "agent",
    name = "module_tool_control",
    version = 1,
    portable
)]
impl ToolControl {
    /// 推送取消到模块局部令牌，订阅立即返回，进度和审计仍可并发转交。
    pub fn subscribe_cancel(
        &self,
        context: CallContext,
        signal: ServiceRef<super::cancellation::StopSignal>,
    ) -> composition_compat::Result<CallEffect<()>> {
        let cancel = self.context.cancel.clone();
        let finished = self.finished.clone();
        Ok(super::cancellation::subscribe(
            context,
            signal,
            Box::pin(async move {
                tokio::select! {
                    biased;
                    _ = finished.cancelled() => false,
                    _ = cancel.cancelled() => true,
                }
            }),
        ))
    }
    /// 查询当前取消；执行结束后也视为停止，拒绝迟到工作。
    pub fn is_cancelled(&self) -> composition_compat::Result<bool> {
        Ok(self.context.cancel.is_cancelled() || self.finished.is_cancelled())
    }
    /// 等待取消或真实执行结束；完成信号保证观察调用可以排空。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        tokio::select! {
            _ = self.context.cancel.cancelled() => {},
            _ = self.finished.cancelled() => {},
        }
        Ok(())
    }
    /// 发送有界进度；结束后的发送明确返回 Closed。
    pub async fn progress(
        &self,
        text: String,
    ) -> composition_compat::Result<()> {
        if self.finished.is_cancelled() {
            return Err(composition_compat::Error::Closed);
        }
        self.context
            .progress
            .send(text)
            .await
            .map_err(|_| composition_compat::Error::Closed)
    }
}

/// 注册的精确代次及显式撤销对象；作用域清理也执行同一撤销。
#[derive(ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.module_tool_ticket", version = 1)]
pub struct Ticket {
    /// 宿主实际分配的 generation，不使用远端声明的代次。
    pub spec: ToolSpec,
    /// 只撤销本次注册的对象能力。
    pub lease: ServiceRef<ToolRegistration>,
}

/// 独占注册回执，重复 revoke 是幂等操作。
pub struct ToolRegistration {
    registration: Rc<RefCell<Option<Registration>>>,
    tools: Tools,
}
#[component_interface(
    namespace = "agent",
    name = "module_tool_registration",
    version = 1,
    portable
)]
impl ToolRegistration {
    /// 撤销精确代次并推进已退休服务的受管回收。
    pub async fn revoke(&self) -> composition_compat::Result<Result<()>> {
        self.registration.borrow_mut().take();
        Ok(self.tools.reap_retired().await)
    }
}

/// 显式装配的目录写能力，复用宿主原 Tools。
#[derive(composition_host::Component)]
pub struct ToolRegistry {
    #[input]
    tools: Tools,
}
#[component_interface(
    namespace = "agent",
    name = "module_tools",
    version = 1,
    portable
)]
impl ToolRegistry {
    /// 组件初始化时建立受管注册容器，供后续短命管理请求使用。
    pub fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<ToolSession>>> {
        super::tool_session::open(context, self.tools.clone())
    }
    /// 校验并注册真实执行回调，清理回执始终归宿主 core。
    pub async fn register(
        &self,
        context: CallContext,
        spec: ToolSpec,
        callback: ServiceRef<ToolCallback>,
    ) -> composition_compat::Result<CallEffect<Result<Ticket>>> {
        let name = spec.name.clone();
        let registration = match self.tools.register(
            spec,
            RemoteTool {
                publisher: context.clone(),
                callback,
            },
        ) {
            Ok(registration) => registration,
            Err(error) => return Ok(CallEffect::read(Err(error))),
        };
        let registration = Rc::new(RefCell::new(Some(registration)));
        let tools = self.tools.clone();
        let cleanup = registration.clone();
        let result = self.ticket(context, &name, registration).await;
        Ok(CallEffect {
            value: Ok(result),
            undo: Some(Box::new(move |_| {
                Box::pin(async move {
                    cleanup.borrow_mut().take();
                    tools.ready().await.map_err(|error| {
                        composition_compat::Error::InvalidOperation(
                            error.to_string(),
                        )
                    })
                })
            })),
        })
    }
    /// 发布已注册服务及目录，不执行远端业务。
    pub async fn ready(&self) -> composition_compat::Result<Result<()>> {
        Ok(self.tools.ready().await)
    }
}
impl ToolRegistry {
    pub(super) fn new(tools: Tools) -> Self {
        Self { tools }
    }
    pub(super) async fn ticket(
        &self,
        context: CallContext,
        name: &str,
        registration: Rc<RefCell<Option<Registration>>>,
    ) -> Result<Ticket> {
        let generation = registration
            .borrow()
            .as_ref()
            .ok_or_else(|| crate::Error::ToolUnavailable(name.into()))?
            .generation();
        self.tools.ready().await?;
        let spec = self
            .tools
            .snapshot()
            .into_iter()
            .find(|spec| spec.name == name && spec.generation == generation)
            .ok_or_else(|| crate::Error::ToolUnavailable(name.into()))?;
        let lease = context
            .publish(Rc::new(ToolRegistration {
                registration,
                tools: self.tools.clone(),
            }))
            .map_err(foreign)?;
        Ok(Ticket {
            spec,
            lease: ServiceRef::new(lease).map_err(foreign)?,
        })
    }
}

pub(super) struct RemoteTool {
    publisher: CallContext,
    callback: ServiceRef<ToolCallback>,
}
impl RemoteTool {
    pub(super) fn new(
        publisher: CallContext,
        callback: ServiceRef<ToolCallback>,
    ) -> Self {
        Self {
            publisher,
            callback,
        }
    }
}
struct Finish(CancellationToken);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
impl Tool for RemoteTool {
    fn execute(
        &self,
        context: ToolContext,
        arguments: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let result = self.execute_content(context, arguments);
        Box::pin(async move { result.await.map(|output| output.value) })
    }
    fn execute_content(
        &self,
        context: ToolContext,
        arguments: serde_json::Value,
    ) -> LocalFuture<Result<ToolOutput>> {
        let publisher = self.publisher.clone();
        let callback = self.callback.clone();
        Box::pin(async move {
            let caller =
                crate::components::tool::current_scope().ok_or_else(|| {
                    crate::Error::Protocol("缺少受管工具调用".into())
                })?;
            let finished = CancellationToken::new();
            let _finish = Finish(finished.clone());
            let input = crate::components::tool::Invocation {
                subject: context.subject,
                agent: context.agent,
                task: context.task,
                run: context.run,
                workspace: context.workspace.clone().into(),
                arguments: crate::protocol::data(arguments).map_err(foreign)?,
            };
            let control = publisher
                .publish(Rc::new(ToolControl { context, finished }))
                .map_err(foreign)?;
            ToolCallbackClient::new(callback.object, caller)
                .map_err(foreign)?
                .execute(input, ServiceRef::new(control).map_err(foreign)?)
                .await
                .map_err(foreign)?
        })
    }
}

/// 装配到原 Application，禁止在模块建立旁路工具目录。
pub async fn install(
    application: &crate::Application,
    tools: Tools,
) -> composition_compat::Result<()> {
    tools.attach(application.clone()).map_err(|error| {
        composition_compat::Error::InvalidOperation(error.to_string())
    })?;
    application
        .install::<ToolRegistry>(ToolRegistryInputs { tools })
        .await?;
    Ok(())
}
fn foreign(error: impl std::fmt::Display) -> crate::Error {
    crate::Error::Protocol(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Noop;
    impl Tool for Noop {
        fn execute(
            &self,
            _: ToolContext,
            _: serde_json::Value,
        ) -> LocalFuture<Result<serde_json::Value>> {
            Box::pin(async { Ok(serde_json::Value::Null) })
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn replaced_registration_cannot_receive_the_new_generations_ticket() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = crate::Application::new();
                app.start().await.unwrap();
                let tools = Tools::in_application(app.clone());
                let spec = ToolSpec {
                    name: "module.generation".into(),
                    description: "精确代次".into(),
                    input: serde_json::json!({"type": "object"}),
                    output: serde_json::json!({"type": "null"}),
                    generation: 0,
                    permission: crate::Permission::Read,
                    parallel: true,
                    default_policy: None,
                };
                let old = tools.register(spec.clone(), Noop).unwrap();
                let old = Rc::new(RefCell::new(Some(old)));
                let scope =
                    app.scope_root("stale-ticket", vec![]).await.unwrap();
                let registry = ToolRegistry::new(tools.clone());
                let ticket = registry.ticket(
                    scope.context().into(),
                    "module.generation",
                    old.clone(),
                );
                tokio::pin!(ticket);
                assert!(
                    futures_util::poll!(&mut ticket).is_pending(),
                    "代次已捕获，真实服务发布正在等 core 回复"
                );
                old.borrow_mut().take();
                let current = tools.register(spec, Noop).unwrap();
                let result = ticket.await;
                assert!(matches!(
                    result,
                    Err(crate::Error::ToolUnavailable(_))
                ));
                let live = tools
                    .snapshot()
                    .into_iter()
                    .find(|spec| spec.name == "module.generation")
                    .unwrap();
                assert_eq!(live.generation, current.generation());
                old.borrow_mut().take();
                assert!(tools.available(&live));
                drop(current);
                tools.ready().await.unwrap();
                scope.close().await.unwrap();
                app.shutdown().await.unwrap();
            })
            .await;
    }
}

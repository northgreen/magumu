//! 原生/外部工具共用的组件边界：实时授权、进度、取消和调用作用域
//!
//! 调用作用域持有工作区锁，获取锁后再授权，避免排队时沿用已撤销权限。
//! 原生任务取消必须等待合作式收尾；已经完成的文件或进程副作用不会自动回滚
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, InterfaceId, ObjectRef,
    component_interface,
};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
pub(crate) fn current_scope() -> Option<GuestContext> {
    composition_compat::active_context()
}

pub(crate) struct BoundTool {
    pub application: Application,
    pub interface: String,
    pub serial: bool,
}
/// 授权后跨组件传递的一次调用，不由参数 JSON 反推运行身份
#[derive(
    composition_compat::ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "agent.tool_invocation", version = 2)]
pub struct Invocation {
    /// 真实执行主体，普通会话不是业务 Task。
    pub subject: crate::ExecutionSubject,
    /// 执行 Agent ID
    pub agent: Id,
    /// 执行 Task ID
    pub task: Id,
    /// 精确 Run ID
    pub run: Id,
    /// 宿主已规范化并授权的工作区根
    pub workspace: crate::protocol::PathValue,
    /// 业务开放参数，仅在 JSON 边缘转换为 Data
    pub arguments: composition_compat::Data,
}
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: name.into(),
        major: 4,
    }
}
/// 将精确工具名和 generation 绑定到固定执行 Shape，旧代次不能绑定同名新实现
pub fn contract(spec: &ToolSpec) -> Contract {
    let encoded = spec
        .name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    ToolService::contract_at(identity(&format!(
        "tool_{encoded}_{}",
        spec.generation
    )))
}
/// 返回进度、取消和一次性实时授权观察者契约
pub fn observer_contract() -> Contract {
    ToolObserver::contract()
}
struct ToolService {
    implementation: Rc<dyn Tool>,
}
#[component_interface(namespace = "agent", name = "tool_template", version = 4)]
impl ToolService {
    pub async fn execute(
        &self,
        context: GuestContext,
        input: Invocation,
        observer: ObjectRef<ToolObserver>,
    ) -> composition_compat::Result<Result<ToolOutput>> {
        let observer =
            ToolObserverClient::new(observer.object, context.clone())?;
        Ok(execute_native(
            self.implementation.clone(),
            context,
            observer,
            input,
        )
        .await)
    }
}
type AuthorizationCheck = Box<dyn FnOnce() -> LocalFuture<Result<()>>>;
/// 调用级观察能力；授权闭包只能消费一次，进度发送权在收尾时撤销
pub struct ToolObserver {
    cancel: CancellationToken,
    progress: Rc<RefCell<Option<mpsc::Sender<String>>>>,
    authorization: RefCell<Option<AuthorizationCheck>>,
}
#[component_interface(namespace = "agent", name = "tool_observer", version = 2)]
impl ToolObserver {
    /// 等待本次调用取消；只能观察，不授予执行或管理权限
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.cancel.cancelled().await;
        Ok(())
    }
    /// 消费锁后授权检查；取消为 Cancelled，重复消费为 PermissionDenied
    pub async fn authorize(&self) -> composition_compat::Result<Result<()>> {
        if self.cancel.is_cancelled() {
            return Ok(Err(Error::Cancelled));
        }
        let check = self.authorization.borrow_mut().take();
        let result = match check {
            Some(check) => check().await,
            None => Err(Error::PermissionDenied("工具授权已消费".into())),
        };
        Ok(result)
    }
    /// 有界发送；取消可中断背压，仍可立即交付的收尾进度优先保留。
    pub async fn progress(
        &self,
        text: String,
    ) -> composition_compat::Result<()> {
        let sender = self
            .progress
            .borrow()
            .as_ref()
            .cloned()
            .ok_or(composition_compat::Error::Closed)?;
        tokio::select! {
            biased;
            result = sender.send(text) => result.map_err(foreign),
            // 取消结束无法投递的诊断等待；调用终态由独立取消信号决定。
            _ = self.cancel.cancelled() => Ok(()),
        }
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工具组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
pub(crate) async fn install(
    application: &Application,
    spec: &ToolSpec,
    implementation: Rc<dyn Tool>,
) -> Result<composition_host::Service> {
    application
        .install::<ToolAssembly>(ToolAssemblyInputs {
            descriptor: contract(spec),
            spec: spec.clone(),
            implementation,
        })
        .await
        .and_then(composition_host::InstalledComponent::into_service)
        .map_err(bridge)
}
#[derive(composition_host::Component)]
#[component(
    contracts = vec![inputs.descriptor.clone()],
    initialize = initialize_tool,
    exports = export_tool,
)]
struct ToolAssembly {
    #[input]
    descriptor: Contract,
    #[inject]
    catalog: super::catalog::CatalogServiceClient,
    #[input]
    spec: ToolSpec,
    #[input]
    implementation: Rc<dyn Tool>,
}
async fn initialize_tool(
    instance: ToolAssembly,
    _owner: GuestContext,
    _executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<ToolAssembly> {
    instance
        .catalog
        .register(instance.spec.clone())
        .await?
        .map_err(foreign)?;
    Ok(instance)
}
fn export_tool(
    instance: Rc<ToolAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    let object = Rc::new(ToolService {
        implementation: instance.implementation.clone(),
    })
    .export_owned(
        &executor,
        owner.core_owner(),
        instance.descriptor.interface.clone(),
    )?;
    Ok(vec![object])
}
/// 将原生实现接到通用观察者；内部任务继承调用上下文和日志span，不能脱离Run归属
async fn execute_native(
    implementation: Rc<dyn Tool>,
    context: GuestContext,
    observer: ToolObserverClient,
    input: Invocation,
) -> Result<ToolOutput> {
    let workspace = input.workspace.try_into().map_err(
        |error: composition_compat::Error| {
            Error::InvalidArguments(error.to_string())
        },
    )?;
    let arguments = match crate::protocol::json(input.arguments) {
        Ok(arguments) => arguments,
        Err(error) => {
            // 原生JSON边界失败也须经过当前授权；此分支没有业务准备或执行。
            observer.authorize().await.map_err(bridge)??;
            return Err(Error::InvalidArguments(error.to_string()));
        }
    };
    let (tx, mut progress) = mpsc::channel(16);
    let cancel = CancellationToken::new();
    let tool_context = ToolContext {
        subject: input.subject,
        agent: input.agent,
        task: input.task,
        run: input.run,
        workspace,
        cancel: cancel.clone(),
        progress: tx,
    };
    let cancelled = observer.cancelled();
    tokio::pin!(cancelled);
    let mut cancellation_seen = false;
    let preparation = composition_compat::in_context(
        context.clone(),
        implementation.prepare(tool_context.clone()),
    );
    tokio::pin!(preparation);
    let progress_stop = CancellationToken::new();
    let mut forwarding = Box::pin(forward_native_progress(
        &mut progress,
        &observer,
        &progress_stop,
    ));
    let mut forwarding_done = false;
    // 绑定资源可能等待锁；准备阶段也转发进度及合作式取消。
    // 未来调用继续在此等待收尾，随后沿原顺序执行实时授权。
    loop {
        tokio::select! {
            biased;
            result = &mut preparation => {
                result?;
                break;
            }
            result = &mut forwarding, if !forwarding_done => {
                forwarding_done = true;
                if let Err(error) = result {
                    cancel.cancel();
                    drop(forwarding);
                    drop(progress);
                    let _ = preparation.await;
                    return Err(error);
                }
            }
            _ = &mut cancelled, if !cancellation_seen => {
                cancellation_seen = true;
                cancel.cancel();
            }
        }
    }
    observer.authorize().await.map_err(bridge)??;
    let scope = context.clone();
    let mut task = tokio::task::spawn_local(
        composition_compat::in_context(scope, async move {
            implementation
                .execute_content(tool_context, arguments)
                .await
        })
        .in_current_span(),
    );
    loop {
        tokio::select! {
            result = &mut task => {
                progress_stop.cancel();
                let forwarded = if forwarding_done {
                    Ok(())
                } else {
                    forwarding.as_mut().await
                };
                drop(forwarding);
                forwarded?;
                return finish_native_tool(
                    result, &mut progress, &observer,
                ).await;
            }
            result = &mut forwarding, if !forwarding_done => {
                forwarding_done = true;
                if let Err(error) = result {
                    drop(forwarding);
                    cancel_native_tool(task, progress, &cancel).await;
                    return Err(error);
                }
            }
            _ = &mut cancelled, if !cancellation_seen => {
                cancellation_seen = true;
                // 取消是协作信号，不是完成；仍等待工具回收进程、锁等资源
                cancel.cancel();
            }
        }
    }
}

/// 串行转发至多一个在途进度调用，主驱动同时轮询准备、执行与取消。
async fn forward_native_progress(
    progress: &mut mpsc::Receiver<String>,
    observer: &ToolObserverClient,
    stop: &CancellationToken,
) -> Result<()> {
    loop {
        let event = tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            event = progress.recv() => event,
        };
        let Some(text) = event else { return Ok(()) };
        send_progress(observer, text).await?;
    }
}

async fn finish_native_tool(
    result: std::result::Result<Result<ToolOutput>, tokio::task::JoinError>,
    progress: &mut mpsc::Receiver<String>,
    observer: &ToolObserverClient,
) -> Result<ToolOutput> {
    // 工具已退出；先转发队列里剩下的进度，再交付终态
    while let Ok(text) = progress.try_recv() {
        send_progress(observer, text).await?;
    }
    result.map_err(|error| {
        Error::PartialEffects(format!("工具可能已产生副作用后panic：{error}"))
    })?
}

async fn cancel_native_tool(
    task: tokio::task::JoinHandle<Result<ToolOutput>>,
    progress: mpsc::Receiver<String>,
    cancel: &CancellationToken,
) {
    cancel.cancel();
    // 断开接收端，唤醒可能因进度背压而阻塞的工具，再等待其收尾
    drop(progress);
    let _ = task.await;
}

async fn send_progress(
    observer: &ToolObserverClient,
    text: String,
) -> Result<()> {
    observer.progress(text).await.map_err(bridge)?;
    Ok(())
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod native_task_tests;

struct ObserverGuard {
    cancel: CancellationToken,
    progress: Rc<RefCell<Option<mpsc::Sender<String>>>>,
}
impl Drop for ObserverGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.progress.borrow_mut().take();
    }
}
pub(crate) async fn execute<F>(
    bound: &BoundTool,
    context: ToolContext,
    args: serde_json::Value,
    authorize: F,
) -> Result<ToolOutput>
where
    F: FnOnce() -> LocalFuture<Result<()>> + 'static,
{
    let scope = bound
        .application
        .scope(
            format!("tool.call:{}", context.run),
            vec![bound.interface.clone(), super::workspace::INTERFACE.into()],
        )
        .await
        .map_err(bridge)?;
    let lock_control = if bound.serial {
        let (control, guard) = super::control::export(
            &bound.application.executor(),
            scope.context(),
            &context.cancel,
        )?;
        if let Err(error) = super::workspace::acquire(
            &scope.context(),
            context.workspace.clone(),
            control,
        )
        .await
        {
            guard.0.cancel();
            scope.close().await.map_err(bridge)?;
            return Err(error);
        }
        Some(guard)
    } else {
        None
    };
    let cancel = context.cancel.child_token();
    let progress = Rc::new(RefCell::new(Some(context.progress)));
    let guard = ObserverGuard {
        cancel: cancel.clone(),
        progress: progress.clone(),
    };
    let authorization =
        RefCell::new(Some(Box::new(authorize) as AuthorizationCheck));
    let observer = Rc::new(ToolObserver {
        cancel,
        progress,
        authorization,
    })
    .export(&bound.application.executor(), scope.context())
    .map_err(bridge)?;
    let input = Invocation {
        subject: context.subject,
        agent: context.agent,
        task: context.task,
        run: context.run,
        workspace: context.workspace.into(),
        arguments: crate::protocol::data(args).map_err(bridge)?,
    };
    let result = async {
        let object = scope.require(&bound.interface).await.map_err(bridge)?;
        let expected = identity(
            bound
                .interface
                .strip_prefix("agent.")
                .unwrap()
                .strip_suffix("/v4")
                .unwrap(),
        );
        let client =
            ToolServiceClient::new_at(object, scope.context(), expected)
                .map_err(bridge)?;
        client
            .execute(input, ObjectRef::new(observer).map_err(bridge)?)
            .await
            .map_err(bridge)?
    }
    .await;
    guard.cancel.cancel();
    if let Some(control) = lock_control {
        control.0.cancel();
    }
    guard.progress.borrow_mut().take();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}

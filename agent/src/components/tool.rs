//! 原生/外部工具共用的组件边界：实时授权、进度、取消和调用作用域
//!
//! 调用作用域持有工作区锁，获取锁后再授权，避免排队时沿用已撤销权限。
//! 原生任务取消必须等待合作式收尾；已经完成的文件或进程副作用不会自动回滚
use crate::*;
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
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
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    agent: Id,
    task: Id,
    run: Id,
    workspace: std::path::PathBuf,
    arguments: serde_json::Value,
}
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: name.into(),
        major: 1,
    }
}
pub fn contract(spec: &ToolSpec) -> Contract {
    let encoded = spec
        .name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Contract {
        interface: identity(&format!("tool_{encoded}_{}", spec.generation)),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "execute".into(),
            Method {
                arguments: vec![Shape::String, Shape::Object(identity("tool_observer"))],
                output: Shape::String,
            },
        )]),
    }
}
pub fn observer_contract() -> Contract {
    Contract {
        interface: identity("tool_observer"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "authorize".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "cancelled".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "progress".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
        ]),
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
    let contract = contract(spec);
    let exported = contract.clone();
    let spec = spec.clone();
    application
        .provide_with(
            contract,
            vec![super::catalog::INTERFACE.into()],
            move |owner, executor| {
                let implementation = implementation.clone();
                let descriptor = exported.clone();
                let spec = spec.clone();
                Box::pin(async move {
                    let catalog = owner.require_object(super::catalog::INTERFACE).await?;
                    catalog
                        .invoke(
                            &owner,
                            "register",
                            vec![Wire::String(serde_json::to_string(&spec).map_err(foreign)?)],
                        )
                        .await?;
                    Object::export(&executor, owner, descriptor, move |context, _, mut args| {
                        let implementation = implementation.clone();
                        Box::pin(async move {
                            let Wire::String(input) = args.remove(0) else {
                                unreachable!()
                            };
                            let Wire::Object(observer) = args.remove(0) else {
                                unreachable!()
                            };
                            let input: Invocation =
                                serde_json::from_str(&input).map_err(foreign)?;
                            let result =
                                execute_native(implementation, context, observer, input).await;
                            Ok(Effect::read(Wire::String(
                                serde_json::to_string(&result).map_err(foreign)?,
                            )))
                        })
                    })
                })
            },
        )
        .await
        .map_err(bridge)
}
/// 将原生实现接到通用观察者；内部任务继承调用上下文和日志span，不能脱离Run归属
async fn execute_native(
    implementation: Rc<dyn Tool>,
    context: GuestContext,
    observer: Object,
    input: Invocation,
) -> Result<serde_json::Value> {
    let Wire::String(answer) = observer
        .invoke(&context, "authorize", vec![])
        .await
        .map_err(bridge)?
    else {
        return Err(Error::Protocol("工具授权返回错误类型".into()));
    };
    serde_json::from_str::<Result<()>>(&answer)??;
    let (tx, mut progress) = mpsc::channel(16);
    let cancel = CancellationToken::new();
    let tool_context = ToolContext {
        agent: input.agent,
        task: input.task,
        run: input.run,
        workspace: input.workspace,
        cancel: cancel.clone(),
        progress: tx,
    };
    let scope = context.clone();
    let mut task = tokio::task::spawn_local(
        composition_compat::in_context(scope, async move {
            implementation.execute(tool_context, input.arguments).await
        })
        .in_current_span(),
    );
    let cancelled = observer.invoke(&context, "cancelled", vec![]);
    tokio::pin!(cancelled);
    let mut cancellation_seen = false;
    let mut progress_closed = false;
    loop {
        tokio::select! {
            result = &mut task => {
                return finish_native_tool(result, &mut progress, &context, &observer).await;
            }
            event = progress.recv(), if !progress_closed => {
                let Some(text) = event else {
                    progress_closed = true;
                    continue;
                };
                if let Err(error) = send_progress(&context, &observer, text).await {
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

async fn finish_native_tool(
    result: std::result::Result<Result<serde_json::Value>, tokio::task::JoinError>,
    progress: &mut mpsc::Receiver<String>,
    context: &GuestContext,
    observer: &Object,
) -> Result<serde_json::Value> {
    // 工具已退出；先转发队列里剩下的进度，再交付终态
    while let Ok(text) = progress.try_recv() {
        send_progress(context, observer, text).await?;
    }
    result
        .map_err(|error| Error::PartialEffects(format!("工具可能已产生副作用后panic：{error}")))?
}

async fn cancel_native_tool(
    task: tokio::task::JoinHandle<Result<serde_json::Value>>,
    progress: mpsc::Receiver<String>,
    cancel: &CancellationToken,
) {
    cancel.cancel();
    // 断开接收端，唤醒可能因进度背压而阻塞的工具，再等待其收尾
    drop(progress);
    let _ = task.await;
}

async fn send_progress(context: &GuestContext, observer: &Object, text: String) -> Result<()> {
    observer
        .invoke(context, "progress", vec![Wire::String(text)])
        .await
        .map_err(bridge)?;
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
) -> Result<serde_json::Value>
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
        if let Err(error) =
            super::workspace::acquire(&scope.context(), context.workspace.clone(), control).await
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
    let authorization = Rc::new(RefCell::new(Some(authorize)));
    let observer = Object::export(
        &bound.application.executor(),
        scope.context(),
        observer_contract(),
        move |_, method, mut args| {
            let cancel = cancel.clone();
            let progress = progress.clone();
            let authorization = authorization.clone();
            Box::pin(async move {
                match method.as_str() {
                    "cancelled" => {
                        cancel.cancelled().await;
                        Ok(Effect::read(Wire::Null))
                    }
                    "authorize" => {
                        if cancel.is_cancelled() {
                            return Ok(Effect::read(Wire::String(
                                serde_json::to_string(&Err::<(), _>(Error::Cancelled))
                                    .map_err(foreign)?,
                            )));
                        }
                        let check = authorization.borrow_mut().take();
                        let result = match check {
                            Some(check) => check().await,
                            None => Err(Error::PermissionDenied("工具授权已消费".into())),
                        };
                        Ok(Effect::read(Wire::String(
                            serde_json::to_string(&result).map_err(foreign)?,
                        )))
                    }
                    "progress" => {
                        let Wire::String(text) = args.remove(0) else {
                            unreachable!()
                        };
                        let sender = progress
                            .borrow()
                            .as_ref()
                            .cloned()
                            .ok_or(composition_compat::Error::Closed)?;
                        sender.send(text).await.map_err(foreign)?;
                        Ok(Effect::read(Wire::Null))
                    }
                    _ => Err(composition_compat::Error::UnknownMethod(method)),
                }
            })
        },
    )
    .map_err(bridge)?;
    let input = Invocation {
        agent: context.agent,
        task: context.task,
        run: context.run,
        workspace: context.workspace,
        arguments: args,
    };
    let result = async {
        let object = scope.require(&bound.interface).await.map_err(bridge)?;
        let Wire::String(output) = scope
            .call(
                &object,
                "execute",
                vec![
                    Wire::String(serde_json::to_string(&input)?),
                    Wire::Object(observer),
                ],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("工具组件返回错误类型".into()));
        };
        serde_json::from_str::<Result<serde_json::Value>>(&output).map_err(Error::from)?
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

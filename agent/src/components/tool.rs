//! 原生/外部工具共用的组件边界：实时授权、进度、取消和调用作用域
//!
//! 调用作用域持有工作区锁，获取锁后再授权，避免排队时沿用已撤销权限。
//! 原生任务取消必须等待合作式收尾；已经完成的文件或进程副作用不会自动回滚
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, InterfaceId, ObjectRef, component_interface,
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
    ToolService::contract_at(identity(&format!("tool_{encoded}_{}", spec.generation)))
}
pub fn observer_contract() -> Contract {
    ToolObserver::contract()
}
struct ToolService {
    implementation: Rc<dyn Tool>,
}
#[component_interface(namespace = "agent", name = "tool_template", version = 1)]
impl ToolService {
    pub async fn execute(
        &self,
        context: GuestContext,
        input: String,
        observer: ObjectRef<ToolObserver>,
    ) -> composition_compat::Result<String> {
        let input = serde_json::from_str(&input).map_err(foreign)?;
        let observer = ToolObserverClient::new(observer.object, context.clone())?;
        let result = execute_native(self.implementation.clone(), context, observer, input).await;
        serde_json::to_string(&result).map_err(foreign)
    }
}
type AuthorizationCheck = Box<dyn FnOnce() -> LocalFuture<Result<()>>>;
pub struct ToolObserver {
    cancel: CancellationToken,
    progress: Rc<RefCell<Option<mpsc::Sender<String>>>>,
    authorization: RefCell<Option<AuthorizationCheck>>,
}
#[component_interface(namespace = "agent", name = "tool_observer", version = 1)]
impl ToolObserver {
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.cancel.cancelled().await;
        Ok(())
    }
    pub async fn authorize(&self) -> composition_compat::Result<String> {
        if self.cancel.is_cancelled() {
            return serde_json::to_string(&Err::<(), _>(Error::Cancelled)).map_err(foreign);
        }
        let check = self.authorization.borrow_mut().take();
        let result = match check {
            Some(check) => check().await,
            None => Err(Error::PermissionDenied("工具授权已消费".into())),
        };
        serde_json::to_string(&result).map_err(foreign)
    }
    pub async fn progress(&self, text: String) -> composition_compat::Result<()> {
        let sender = self
            .progress
            .borrow()
            .as_ref()
            .cloned()
            .ok_or(composition_compat::Error::Closed)?;
        sender.send(text).await.map_err(foreign)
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
#[component(contracts=vec![inputs.descriptor.clone()],initialize=initialize_tool,exports=export_tool)]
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
        .register(serde_json::to_string(&instance.spec).map_err(foreign)?)
        .await?;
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
) -> Result<serde_json::Value> {
    let answer = observer.authorize().await.map_err(bridge)?;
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
    let cancelled = observer.cancelled();
    tokio::pin!(cancelled);
    let mut cancellation_seen = false;
    let mut progress_closed = false;
    loop {
        tokio::select! {
            result = &mut task => {
                return finish_native_tool(result, &mut progress, &observer).await;
            }
            event = progress.recv(), if !progress_closed => {
                let Some(text) = event else {
                    progress_closed = true;
                    continue;
                };
                if let Err(error) = send_progress(&observer, text).await {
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
    observer: &ToolObserverClient,
) -> Result<serde_json::Value> {
    // 工具已退出；先转发队列里剩下的进度，再交付终态
    while let Ok(text) = progress.try_recv() {
        send_progress(observer, text).await?;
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

async fn send_progress(observer: &ToolObserverClient, text: String) -> Result<()> {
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
    let authorization = RefCell::new(Some(Box::new(authorize) as AuthorizationCheck));
    let observer = Rc::new(ToolObserver {
        cancel,
        progress,
        authorization,
    })
    .export(&bound.application.executor(), scope.context())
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
        let expected = identity(
            bound
                .interface
                .strip_prefix("agent.")
                .unwrap()
                .strip_suffix("/v1")
                .unwrap(),
        );
        let client =
            ToolServiceClient::new_at(object, scope.context(), expected).map_err(bridge)?;
        let output = client
            .execute(
                serde_json::to_string(&input)?,
                ObjectRef::new(observer).map_err(bridge)?,
            )
            .await
            .map_err(bridge)?;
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

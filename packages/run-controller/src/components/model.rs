//! 语言无关的模型服务与客户端，不把原生Model引用暴露给消费者
//!
//! generate用受管观察者传输类型化事件/取消，保留业务错误类型。
//! 调用完成后显式撤销发送权，不能等待脚本GC关闭通道，否则Worker会一直等待流结束
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, InterfaceId, Object, ObjectRef,
    TypedEffect, component_interface,
};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

#[path = "model_batch.rs"]
pub(crate) mod batching;
#[path = "model_calibration.rs"]
mod calibration;
#[path = "model_paged_count.rs"]
mod paged_count;
#[path = "model_task_budget.rs"]
mod task_budget;
pub(crate) use paged_count::count_paged;
use task_budget::task_admission;

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{Method, Shape};
    use std::collections::BTreeMap;
    #[tokio::test]
    async fn cancellation_keeps_already_received_partial_text() {
        let (tx, mut rx) = mpsc::channel(32);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let observer = ModelObserver {
            task_admission: None,
            retry_admission: None,
            root_cancel: cancel.clone(),
            cancel,
            events: Rc::new(RefCell::new(Some(tx))),
        };
        observer
            .push(ModelEvent::Text("已接收部分".into()))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(rx.recv().await,
            Some(ModelEvent::Text(s)) if s == "已接收部分"));
    }
    #[test]
    fn generated_models_and_observer_reject_previous_wire_contracts() {
        let observer_id = InterfaceId {
            namespace: "agent".into(),
            name: "model_observer".into(),
            major: 1,
        };
        let observer = Contract {
            interface: observer_id.clone(),
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "push".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::Null,
                    },
                ),
                (
                    "cancelled".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Null,
                    },
                ),
            ]),
        };
        assert_ne!(
            observer_contract().fingerprint().unwrap(),
            observer.fingerprint().unwrap()
        );
        for (alias, name) in
            [("demo", "model_64656d6f"), ("p/m", "model_702f6d")]
        {
            let previous = Contract {
                interface: InterfaceId {
                    namespace: "agent".into(),
                    name: name.into(),
                    major: 1,
                },
                types: BTreeMap::new(),
                methods: BTreeMap::from([
                    (
                        "generate".into(),
                        Method {
                            arguments: vec![
                                Shape::String,
                                Shape::Object(observer_id.clone()),
                            ],
                            output: Shape::String,
                        },
                    ),
                    (
                        "tokens".into(),
                        Method {
                            arguments: vec![Shape::String],
                            output: Shape::Integer {
                                signed: false,
                                bits: 64,
                            },
                        },
                    ),
                ]),
            };
            assert_ne!(
                contract(alias).fingerprint().unwrap(),
                previous.fingerprint().unwrap()
            );
        }
    }
}

/// 契约名称由稳定别名编码，避免用户模型名中的符号改变接口身份
pub fn interface(alias: &str) -> String {
    let encoded = alias
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!("agent.model_{encoded}/v6")
}
/// 将模型 alias 绑定到统一 generate/tokens Shape，不暴露原生模型引用
pub fn contract(alias: &str) -> Contract {
    ModelService::contract_at(identity_for_key(&interface(alias)))
}
fn identity_for_key(key: &str) -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: key
            .strip_prefix("agent.")
            .unwrap()
            .strip_suffix("/v6")
            .unwrap()
            .into(),
        major: 6,
    }
}
pub(crate) struct ModelService {
    implementation: Rc<dyn Model>,
    calibration: Rc<RefCell<calibration::Calibration>>,
}
impl ModelService {
    pub(crate) fn new(implementation: Rc<dyn Model>) -> Self {
        Self {
            implementation,
            calibration: Rc::default(),
        }
    }
}
#[component_interface(
    namespace = "agent",
    name = "model_template",
    version = 6
)]
impl ModelService {
    pub fn tokens(&self, input: TokenInput) -> composition_compat::Result<u64> {
        let input = self.implementation.token_input(&input).map_err(foreign)?;
        Ok(self.calibration.borrow().estimate(&input) as u64)
    }
    pub async fn generate(
        &self,
        context: GuestContext,
        request: ModelRequest,
        observer: ObjectRef<ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let observer =
            ModelObserverClient::new(observer.object, context.clone())?;
        generate_observed(
            self.implementation.clone(),
            self.calibration.clone(),
            context,
            observer,
            request,
        )
        .await
    }
}
/// 单次生成的事件/取消能力；收尾显式撤销 Sender，不依赖语言 GC
pub struct ModelObserver {
    task_admission: Option<TaskAdmission>,
    retry_admission: Option<RetryAdmission>,
    root_cancel: CancellationToken,
    cancel: CancellationToken,
    events: Rc<RefCell<Option<mpsc::Sender<ModelEvent>>>>,
}
#[component_interface(
    namespace = "agent",
    name = "model_observer",
    version = 4
)]
impl ModelObserver {
    /// Provider 每次额外尝试前调用；用途所有者重新持久预留费用。
    /// 这属于控制能力；模型事件与首事件锁存状态保持不变。
    pub async fn admit_retry(&self) -> composition_compat::Result<Result<()>> {
        if self.root_cancel.is_cancelled() || self.cancel.is_cancelled() {
            return Ok(Err(Error::Cancelled));
        }
        let fee = self
            .retry_admission
            .as_ref()
            .map_or(Ok(()), |admit| admit());
        if fee.is_err() {
            return Ok(fee);
        }
        Ok(match &self.task_admission {
            Some(admit) => admit().await,
            None => Ok(()),
        })
    }
    /// 等待应用或当前请求取消，并传播到本地请求 token
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        tokio::select! {
            _ = self.root_cancel.cancelled() => self.cancel.cancel(),
            _ = self.cancel.cancelled() => {},
        }
        Ok(())
    }
    /// 向有界事件通道发布已接受的event；发送权撤销为Closed。
    ///
    /// await 前克隆发送端并释放 RefCell 借用，避免背压阻塞收尾撤销
    pub async fn push(
        &self,
        event: ModelEvent,
    ) -> composition_compat::Result<Result<()>> {
        let events = self
            .events
            .borrow()
            .as_ref()
            .cloned()
            .ok_or(composition_compat::Error::Closed)?;
        // 取消由独立能力通知生产者；Worker持续排空已接受事件后保存部分正文。
        // 消费者退出会关闭通道，解除背压，不能让取消丢弃本批已接收的前缀。
        let result = tokio::select! {
            biased;
            result = events.reserve() => match result {
                Ok(permit) => { permit.send(event); Ok(()) }
                Err(_) => Err(Error::Cancelled),
            },
            _ = self.root_cancel.cancelled() => {
                events.try_send(event).map_err(|_| Error::Cancelled)
            },
            _ = self.cancel.cancelled() => {
                events.try_send(event).map_err(|_| Error::Cancelled)
            },
        };
        Ok(result)
    }
}
pub(crate) fn observer_contract() -> Contract {
    ModelObserver::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    match error {
        composition_compat::Error::PayloadTooLarge => {
            Error::Compute(crate::ComputeError::PayloadTooLarge)
        }
        composition_compat::Error::Core(
            composition_core::Error::ActivationFailed(ref detail),
        ) if detail == "PayloadTooLarge" => {
            Error::Compute(crate::ComputeError::PayloadTooLarge)
        }
        error => Error::Protocol(format!("组件调用失败：{error}")),
    }
}
fn foreign(error: Error) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}

/// 装配原生实现；返回的Models只包含组件客户端，不暴露实现Rc
pub async fn install(
    application: &Application,
    models: Models,
) -> Result<Models> {
    let mut clients = Models::new();
    for (alias, implementation) in models {
        super::model_directory::declare(application, &alias).await?;
        let descriptor = contract(&alias);
        if let Ok(previous) =
            application.interfaces().describe(&interface(&alias))
        {
            if previous.fingerprint().map_err(bridge)?
                != descriptor.fingerprint().map_err(bridge)?
            {
                return Err(Error::Configuration("模型组件契约不匹配".into()));
            }
            clients.insert(alias.clone(), client(application.clone(), &alias));
            continue;
        }
        application
            .install::<ModelAssembly>(ModelAssemblyInputs {
                descriptor,
                implementation,
            })
            .await
            .map_err(bridge)?;
        clients.insert(alias.clone(), client(application.clone(), &alias));
    }
    Ok(clients)
}
#[derive(composition_host::Component)]
#[component(contracts=vec![inputs.descriptor.clone()],exports=export_model_assembly)]
struct ModelAssembly {
    #[input]
    descriptor: Contract,
    #[input]
    implementation: Rc<dyn Model>,
}
fn export_model_assembly(
    instance: Rc<ModelAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    Ok(vec![export(
        &executor,
        owner,
        instance.descriptor.clone(),
        instance.implementation.clone(),
    )?])
}
/// Adapter客户端与普通模型使用相同的观察流/取消桥，不复制一套事件执行器
pub(crate) fn export(
    executor: &composition_compat::LocalExecutor,
    owner: composition_compat::GuestContext,
    descriptor: Contract,
    implementation: Rc<dyn Model>,
) -> composition_compat::Result<Object> {
    let expected = ModelService::contract_at(descriptor.interface.clone());
    if expected.fingerprint()? != descriptor.fingerprint()? {
        return Err(composition_compat::Error::ContractMismatch(
            "模型方法结构".into(),
        ));
    }
    Rc::new(ModelService::new(implementation)).export_owned(
        executor,
        owner.core_owner(),
        descriptor.interface,
    )
}

/// 生成任务保留原调用上下文和日志span；取消只发信号，仍等待任务实际退出
async fn generate_observed(
    implementation: Rc<dyn Model>,
    calibration: Rc<RefCell<calibration::Calibration>>,
    context: composition_compat::GuestContext,
    observer: ModelObserverClient,
    request: ModelRequest,
) -> composition_compat::Result<TypedEffect<Result<()>>> {
    let frozen = implementation
        .token_input(&TokenInput::Request {
            messages: request.messages.clone(),
            tools: request.tools.clone(),
        })
        .map_err(foreign)?;
    let mut sample = calibration::Sample::default();
    let cancel = CancellationToken::new();
    let (sender, mut events) = mpsc::channel(32);
    let task = tokio::task::spawn_local(
        composition_compat::in_context(
            context.clone(),
            implementation.generate(request, sender, cancel.clone()),
        )
        .in_current_span(),
    );
    let cancelled = observer.cancelled();
    tokio::pin!(cancelled);
    let mut cancellation_seen = false;
    let mut forwarding_error = None;
    let mut batch = batching::TextBatch::default();

    loop {
        // 同一批future跨取消通知继续存在，已接收的正文不能随select落选丢弃。
        let event = {
            let next = batch.recv(&mut events);
            tokio::pin!(next);
            loop {
                tokio::select! {
                    event = &mut next => break event,
                    _ = &mut cancelled, if !cancellation_seen => {
                        cancellation_seen = true;
                        cancel.cancel();
                    }
                }
            }
        };
        let Some(event) = event else {
            break;
        };
        sample.event(&event);
        let result = observer.push(event).await;
        if !matches!(result, Ok(Ok(()))) {
            forwarding_error = Some(result);
            cancel.cancel();
            break;
        }
    }

    // 观察者失效时先解除事件通道背压，再等待生成任务，不能遗留后台生产者
    batch.report();
    drop(events);
    let result = task
        .await
        .map_err(|error| Error::Model(error.to_string()))
        .and_then(|result| result);
    if let Some(error) = forwarding_error {
        return Ok(TypedEffect {
            value: error,
            undo: None,
        });
    }
    if result.is_err() || cancellation_seen {
        sample.failed();
    }
    calibration.borrow_mut().observe(frozen, sample);
    Ok(TypedEffect::read(result))
}
/// 同一契约可由Lua或原生动态模块提供，此客户端不依赖实现语言
pub fn client(application: Application, alias: &str) -> Rc<dyn Model> {
    Rc::new(ServiceModel {
        retry_admission: None,
        application,
        interface: interface(alias),
    })
}
struct ServiceModel {
    retry_admission: Option<RetryAdmission>,
    application: Application,
    interface: String,
}
pub(crate) type RetryAdmission = Rc<dyn Fn() -> Result<()>>;
type TaskAdmission = Rc<dyn Fn() -> LocalFuture<Result<()>>>;
/// 用途所有者保留费用权威；每个重试准入仍经该请求的 core 观察者能力。
pub(crate) fn client_with_retry_admission(
    application: Application,
    alias: &str,
    retry_admission: RetryAdmission,
) -> Rc<dyn Model> {
    Rc::new(ServiceModel {
        application,
        interface: interface(alias),
        retry_admission: Some(retry_admission),
    })
}
pub(crate) async fn count(
    application: &Application,
    alias: &str,
    input: TokenInput,
) -> Result<usize> {
    let name = interface(alias);
    count_interface(application, &name, input).await
}
async fn count_interface(
    application: &Application,
    name: &str,
    input: TokenInput,
) -> Result<usize> {
    let scope = application
        .scope("model.count", vec![name.to_owned()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(name).await.map_err(bridge)?;
        let client = ModelServiceClient::new_at(
            object,
            scope.context(),
            identity_for_key(name),
        )
        .map_err(bridge)?;
        let value = client.tokens(input).await.map_err(bridge)?;
        usize::try_from(value).map_err(|_| Error::ContextBudgetExceeded)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
struct CancelOnDrop(
    CancellationToken,
    Rc<RefCell<Option<mpsc::Sender<ModelEvent>>>>,
);
/// 非聊天能力也通过真实Provider槽准入；观察者归请求Scope，取消后先唤醒再排空。
pub(crate) async fn with_provider_budget<T>(
    application: &Application,
    provider: &str,
    model: &str,
    cancel: CancellationToken,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let scope = application
        .scope(
            "semantic.budget.observer",
            vec![super::model_budget::INTERFACE.into()],
        )
        .await
        .map_err(bridge)?;
    let child = cancel.child_token();
    let sender = Rc::new(RefCell::new(None));
    let guard = CancelOnDrop(child.clone(), sender.clone());
    let observer = Rc::new(ModelObserver {
        task_admission: None,
        retry_admission: None,
        root_cancel: application.cancellation(),
        cancel: child,
        events: sender,
    })
    .export(&application.executor(), scope.context())
    .map_err(bridge)?;
    let result = async {
        let object = scope
            .require(super::model_budget::INTERFACE)
            .await
            .map_err(bridge)?;
        let model_budget = super::model_budget::ModelBudgetClient::new(
            object,
            scope.context(),
        )
        .map_err(bridge)?;
        model_budget
            .acquire(
                model.into(),
                ObjectRef::new(observer.clone()).map_err(bridge)?,
            )
            .await
            .map_err(bridge)??;
        let budget =
            super::providers::acquire_budget(application, provider, observer)
                .await?;
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            value = work => value,
        };
        guard.0.cancel();
        let cleanup = budget.close().await;
        result.and_then(|value| cleanup.map(|_| value))
    }
    .await;
    guard.0.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
        self.1.borrow_mut().take();
    }
}
impl Model for ServiceModel {
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        let application = self.application.clone();
        let interface = self.interface.clone();
        Box::pin(async move {
            count_interface(&application, &interface, input).await
        })
    }
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let application = self.application.clone();
        let interface = self.interface.clone();
        let retry_admission = self.retry_admission.clone();
        Box::pin(async move {
            let mut request = request;
            let task_admission =
                task_admission(&application, &interface, &mut request).await?;
            let root_cancel = application.cancellation();
            let dependencies =
                vec![interface.clone(), super::model_budget::INTERFACE.into()];
            let scope = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                _ = root_cancel.cancelled() => return Err(Error::Cancelled),
                scope = application.scope("model.request", dependencies) => scope.map_err(bridge)?,
            };
            let request_cancel = cancel.child_token();
            let sender = Rc::new(RefCell::new(Some(events)));
            let _cancel = CancelOnDrop(request_cancel.clone(), sender.clone());
            let owner = scope.context();
            let event_sender = sender.clone();
            let observer = Rc::new(ModelObserver {
                task_admission,
                retry_admission,
                root_cancel,
                cancel: request_cancel,
                events: event_sender,
            })
            .export(&application.executor(), owner)
            .map_err(bridge)?;
            let result = async {
                let budget = scope
                    .require(super::model_budget::INTERFACE)
                    .await
                    .map_err(bridge)?;
                let budget = super::model_budget::ModelBudgetClient::new(
                    budget,
                    scope.context(),
                )
                .map_err(bridge)?;
                let result = budget
                    .acquire(
                        interface.clone(),
                        ObjectRef::new(observer.clone()).map_err(bridge)?,
                    )
                    .await
                    .map_err(bridge)?;
                result?;
                let model = scope.require(&interface).await.map_err(bridge)?;
                let client = ModelServiceClient::new_at(
                    model,
                    scope.context(),
                    identity_for_key(&interface),
                )
                .map_err(bridge)?;
                let observer = ObjectRef::new(observer).map_err(bridge)?;
                client.generate(request, observer).await.map_err(bridge)?
            }
            .await;
            _cancel.0.cancel();
            _cancel.1.borrow_mut().take();
            let cleanup = scope.close().await.map_err(bridge);
            result.and(cleanup)
        })
    }
}

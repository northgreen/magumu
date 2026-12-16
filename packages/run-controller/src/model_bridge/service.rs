//! 旧API对象只转换wire，生成、计数和传输均调用独立领域受管服务。
use super::paged_count::PagedCountOutcome;
use crate::*;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{GuestContext, LocalExecutor, ObjectRef, TypedEffect};
use magumu_agent::{execution::CallFailure, interfaces as k};
use magumu_model::{
    FactoryClient,
    service::{Admission, Bindings, CountPageSource},
};
use std::rc::Rc;

pub(crate) struct Backend {
    pub factory: super::factory_pool::Factories,
    pub alias: String,
    pub owner: GuestContext,
    pub executor: LocalExecutor,
    pub attachments: Option<ServiceRef<k::AttachmentReader>>,
}
pub(super) fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("模型受管调用失败：{error}"))
}
pub(super) fn failure(value: CallFailure) -> Error {
    if let Some(error) = magumu_model::Failure::from_call_failure(&value) {
        return error.into();
    }
    if value.domain == "run_controller"
        && let Ok(json) = value.payload.as_ref().clone().into_json()
        && let Ok(error) = serde_json::from_value(json)
    {
        return error;
    }
    if value.kind == magumu_agent::execution::FailureKind::Cancelled {
        return Error::Cancelled;
    }
    Error::Model(format!("{}:{}", value.domain, value.code))
}
impl Backend {
    pub(crate) async fn count_paged(
        &self,
        caller: GuestContext,
        header: magumu_agent::model::Request,
        source: ServiceRef<CountPageSource>,
    ) -> Result<PagedCountOutcome> {
        let factory = self.factory.paged_for_caller(&caller).await?;
        super::paged_count::count(
            caller,
            factory,
            self.alias.clone(),
            header,
            source,
        )
        .await
    }

    pub async fn tokens(
        &self,
        caller: GuestContext,
        input: TokenInput,
    ) -> composition_compat::Result<u64> {
        let factory =
            self.factory.for_caller(&caller).await.map_err(|error| {
                composition_compat::Error::InvalidOperation(error.to_string())
            })?;
        let result =
            FactoryClient::new(factory.object, CallContext::caller(caller))?
                .count(
                    self.alias.clone(),
                    super::dto::counting(input).map_err(|error| {
                        composition_compat::Error::InvalidOperation(
                            error.to_string(),
                        )
                    })?,
                )
                .await?;
        result.map_err(|error| {
            composition_compat::Error::InvalidOperation(
                failure(error).to_string(),
            )
        })
    }
    pub async fn generate(
        &self,
        caller: GuestContext,
        input: ModelRequest,
        observer: ObjectRef<crate::components::model::ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let context = CallContext::local(
            caller.clone(),
            self.owner.clone(),
            self.executor.clone(),
        );
        let request = match super::dto::request(&input) {
            Ok(request) => request,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let audit = input
            .audit
            .map(super::dto::audit)
            .unwrap_or_else(magumu_model::network_audit::correlation);
        let admission = ServiceRef::new(context.publish(Rc::new(
            Admission(Rc::new(move |_, _| {
                let audit = audit.clone();
                Box::pin(async move { Ok(Ok(audit)) })
            })),
        ))?)?;
        let signal = k::Signal::default();
        let cancel = signal.cancel.clone();
        let done = tokio_util::sync::CancellationToken::new();
        let control = k::Control {
            signal: ServiceRef::new(context.publish(Rc::new(signal))?)?,
        };
        let old_observer = crate::components::model::ModelObserverClient::new(
            observer.object,
            caller.clone(),
        )?;
        let cancelling = old_observer.clone();
        let finished = done.clone();
        let output = ServiceRef::new(context.publish(Rc::new(
            k::Observer(Rc::new(move |_, event| {
                let observer = old_observer.clone();
                Box::pin(async move {
                    let event = super::dto::event(event).map_err(|error| {
                        composition_compat::Error::InvalidOperation(
                            error.to_string(),
                        )
                    })?;
                    Ok(observer.push(event).await?.map_err(encode_failure))
                })
            })),
        ))?)?;
        let cancellation = tokio::task::spawn_local(async move {
            tokio::select! {
                _ = finished.cancelled() => {},
                _ = cancelling.cancelled() => cancel.cancel(),
            }
        });
        let operation = async {
            let factory = match self.factory.for_caller(&caller).await {
                Ok(factory) => factory,
                Err(error) => return Ok(Err(error)),
            };
            let factory = FactoryClient::new(factory.object, context.clone())?;
            let model = match factory
                .open(
                    self.alias.clone(),
                    Bindings {
                        admission,
                        attachments: self.attachments.clone(),
                    },
                )
                .await?
            {
                Ok(model) => model,
                Err(error) => return Ok(Err(failure(error))),
            };
            let result = k::ModelClient::new(model.object, context)?
                .generate(request, output, control)
                .await?;
            Ok(result.map_err(failure))
        }
        .await;
        done.cancel();
        cancellation.await.map_err(|_| {
            composition_compat::Error::InvalidOperation(
                "模型取消桥收尾失败".into(),
            )
        })?;
        operation.map(TypedEffect::read)
    }
}

pub(crate) fn attachment_reader(
    context: &CallContext,
    store: AttachmentStore,
) -> composition_compat::Result<ServiceRef<k::AttachmentReader>> {
    ServiceRef::new(context.publish(Rc::new(k::AttachmentReader(Rc::new(
        move |_, image| {
            let store = store.clone();
            Box::pin(async move {
                let image = ImageRef {
                    digest: image.digest,
                    mime: image.mime,
                    width: image.width,
                    height: image.height,
                    bytes: image.bytes,
                    source: image.source,
                };
                let result = store
                    .read(&image)
                    .await
                    .map(composition_compat::Bytes)
                    .map_err(encode_failure);
                Ok(result)
            })
        },
    ))))?)
}

pub(super) fn encode_failure(error: Error) -> CallFailure {
    // 模型失败恢复中立领域，确保HTTP/timeout重试规则仍按原类型工作。
    if let Ok(value) = serde_json::to_value(&error) {
        if let Ok(model) =
            serde_json::from_value::<magumu_model::Failure>(value.clone())
        {
            return model.into_call_failure();
        }
        return CallFailure {
            invocation: None,
            kind: magumu_agent::execution::FailureKind::Provider,
            domain: "run_controller".into(),
            code: error.kind().into(),
            message: error.kind().into(),
            payload: super::dto::data(value)
                .expect("业务失败固定JSON形状")
                .into(),
        };
    }
    CallFailure::kernel(
        magumu_agent::execution::FailureKind::Contract,
        "failure_projection",
        "业务失败投影失败",
    )
}

#[derive(Clone)]
pub(crate) struct ProviderBindings {
    pub context: CallContext,
    pub caller: GuestContext,
    pub application: Application,
    pub provider: String,
    pub backend: composition_compat::Object,
}

pub(crate) async fn provider_generate(
    bindings: ProviderBindings,
    factory: ServiceRef<magumu_model::service::ProviderFactory>,
    model: String,
    input: ModelRequest,
    observer: ObjectRef<crate::components::model::ModelObserver>,
) -> Result<()> {
    let context = bindings.context.clone();
    let request = super::dto::request(&input)?;
    let expected = request.clone();
    let mut source = input.audit.clone().unwrap_or_default();
    source.request = Some(
        source
            .request
            .unwrap_or_else(crate::network_audit::next_request),
    );
    let attempt_audit = Rc::new(std::cell::RefCell::new(source));
    let admitted_audit = attempt_audit.clone();
    let observer = crate::components::model::ModelObserverClient::new(
        observer.object,
        bindings.caller.clone(),
    )
    .map_err(bridge)?;
    let admission_observer = observer.clone();
    let admission = ServiceRef::new(
        context
            .publish(Rc::new(Admission(Rc::new(move |_, (attempt, _)| {
                let observer = admission_observer.clone();
                let admitted_audit = admitted_audit.clone();
                Box::pin(async move {
                    if attempt.ordinal > 1
                        && let Err(error) = observer.admit_retry().await?
                    {
                        return Ok(Err(encode_failure(error)));
                    }
                    let mut audit = admitted_audit.borrow_mut();
                    audit.attempt = attempt.ordinal;
                    Ok(Ok(super::dto::audit(audit.clone())))
                })
            }))))
            .map_err(bridge)?,
    )
    .map_err(bridge)?;
    let signal = k::Signal::default();
    let cancel = signal.cancel.clone();
    let done = tokio_util::sync::CancellationToken::new();
    let control = k::Control {
        signal: ServiceRef::new(
            context.publish(Rc::new(signal)).map_err(bridge)?,
        )
        .map_err(bridge)?,
    };
    let cancellation_observer = observer.clone();
    let finished = done.clone();
    let wire_events = Rc::new(std::cell::RefCell::new(None));
    let pending = wire_events.clone();
    let output = ServiceRef::new(
        context
            .publish(Rc::new(k::Observer(Rc::new(move |_, _event| {
                let observer = observer.clone();
                let event = pending.borrow_mut().take();
                Box::pin(async move {
                    let event = event.ok_or_else(|| {
                        composition_compat::Error::InvalidOperation(
                            "模型事件缺少原wire投影".into(),
                        )
                    })?;
                    Ok(observer.push(event).await?.map_err(encode_failure))
                })
            }))))
            .map_err(bridge)?,
    )
    .map_err(bridge)?;
    let old_input = input.clone();
    let delegate = ServiceRef::new(
        context
            .publish(Rc::new(k::Model(Rc::new(
                move |_, (request, observer, control)| {
                    let expected = expected.clone();
                    let mut input = old_input.clone();
                    input.audit = Some(attempt_audit.borrow().clone());
                    let bindings = bindings.clone();
                    let wire_events = wire_events.clone();
                    Box::pin(async move {
                        if request != expected {
                            return Ok(Err(encode_failure(
                                Error::InvalidArguments(
                                    "冻结模型请求失配".into(),
                                ),
                            )));
                        }
                        invoke_backend(
                            bindings,
                            input,
                            observer,
                            control,
                            wire_events,
                        )
                        .await
                    })
                },
            ))))
            .map_err(bridge)?,
    )
    .map_err(bridge)?;
    let counter = ServiceRef::new(
        context
            .publish(Rc::new(magumu_model::service::Counter(Rc::new(
                move |_, _| {
                    Box::pin(async {
                        Ok(Err(encode_failure(Error::InvalidArguments(
                            "生成能力未授予独立计数用途".into(),
                        ))))
                    })
                },
            ))))
            .map_err(bridge)?,
    )
    .map_err(bridge)?;
    let cancelling = tokio::task::spawn_local(async move {
        tokio::select! {
            _ = finished.cancelled() => {},
            _ = cancellation_observer.cancelled() => cancel.cancel(),
        }
    });
    let result = async {
        let factory = magumu_model::service::ProviderFactoryClient::new(
            factory.object,
            context.clone(),
        )
        .map_err(bridge)?;
        let bound = factory
            .bind(
                model,
                magumu_model::service::ProviderBinding {
                    backend: delegate,
                    counter,
                    admission,
                },
            )
            .await
            .map_err(bridge)?
            .map_err(failure)?;
        k::ModelClient::new(bound.object, context)
            .map_err(bridge)?
            .generate(request, output, control)
            .await
            .map_err(bridge)?
            .map_err(failure)
    }
    .await;
    done.cancel();
    cancelling
        .await
        .map_err(|_| Error::Model("模型取消桥收尾失败".into()))?;
    result
}

struct WireObserver {
    context: CallContext,
    observer: ServiceRef<k::Observer>,
    cancel: tokio_util::sync::CancellationToken,
    calls: std::cell::Cell<bool>,
    serial: tokio::sync::Mutex<()>,
    pending: Rc<std::cell::RefCell<Option<ModelEvent>>>,
}
#[composition_compat::component_interface(
    namespace = "agent",
    name = "model_observer",
    version = 4
)]
impl WireObserver {
    pub async fn admit_retry(&self) -> composition_compat::Result<Result<()>> {
        Ok(Err(Error::InvalidArguments(
            "Adapter后端重试由Provider服务管理".into(),
        )))
    }
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.cancel.cancelled().await;
        Ok(())
    }
    pub async fn push(
        &self,
        event: ModelEvent,
    ) -> composition_compat::Result<Result<()>> {
        let _serial = self.serial.lock().await;
        let neutral = super::dto::neutral_event(event.clone(), &self.calls)
            .map_err(|error| {
                composition_compat::Error::InvalidOperation(error.to_string())
            })?;
        self.pending.replace(Some(event));
        let result = async {
            k::ObserverClient::new(
                self.observer.object.clone(),
                self.context.clone(),
            )?
            .emit(neutral)
            .await
        }
        .await;
        self.pending.take();
        Ok(result?.map_err(failure))
    }
}
async fn invoke_backend(
    bindings: ProviderBindings,
    input: ModelRequest,
    observer: ServiceRef<k::Observer>,
    control: k::Control,
    pending: Rc<std::cell::RefCell<Option<ModelEvent>>>,
) -> composition_compat::Result<magumu_agent::execution::CallResult<()>> {
    use composition_compat::ExportObject;
    let ProviderBindings {
        context,
        caller,
        application,
        provider,
        backend,
    } = bindings;
    let scope = application
        .scope_in(&caller, "provider.attempt", vec![])
        .await?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut permit = None;
    let mut audit_failed = false;
    let result = async {
        let proxy = Rc::new(WireObserver {
            context: context.clone(),
            observer,
            cancel: cancel.clone(),
            calls: std::cell::Cell::new(false),
            serial: tokio::sync::Mutex::new(()),
            pending,
        })
        .export(&application.executor(), scope.context())?;
        let proxy = ObjectRef::new(proxy)?;
        let client = crate::components::adapter::ApiModelServiceClient::new(
            backend,
            scope.context(),
        )?;
        let subscription = control.subscribe(&context).await?;
        let waiting = subscription.wait();
        tokio::pin!(waiting);
        let operation = async {
            // The application slot is shared with discovery and semantic calls.
            // Keep it beyond the accepted call until the attempt scope drains.
            permit =
                match crate::components::providers::acquire_budget_cancellable(
                    &application,
                    &provider,
                    proxy.object.clone(),
                    &cancel,
                )
                .await
                {
                    Ok(permit) => Some(permit),
                    Err(error) => return Ok(Err(error)),
                };
            client.generate(input, proxy).await
        };
        tokio::pin!(operation);
        let mut signalled = None;
        let result = tokio::select! {
            biased;
            result = &mut waiting => {
                cancel.cancel();
                signalled = Some(result);
                operation.await
            },
            result = &mut operation => result,
        };
        // 发送后审计失败必须穿过取消、订阅及 Scope 回收完整保留。
        audit_failed = matches!(&result, Ok(Err(Error::NetworkAuditAfterSend)));
        cancel.cancel();
        let released = subscription.release().await;
        let stopped = match signalled {
            Some(result) => result,
            None => waiting.await,
        };
        if audit_failed {
            return Ok(Err(Error::NetworkAuditAfterSend));
        }
        released?;
        if stopped? {
            return Ok(Err(Error::Cancelled));
        }
        result
    }
    .await;
    cancel.cancel();
    let drained = scope.close().await;
    let released = match permit {
        Some(permit) => permit.close().await,
        None => Ok(()),
    };
    if audit_failed {
        return Ok(Err(encode_failure(Error::NetworkAuditAfterSend)));
    }
    if drained.is_err() || released.is_err() {
        return Ok(Err(encode_failure(Error::PartialEffects(format!(
            "Provider尝试资源清理失败：scope={drained:?}；permit={released:?}；调用={result:?}"
        )))));
    }
    Ok(result?.map_err(encode_failure))
}

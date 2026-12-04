//! 第三方API对象通过中立内核能力接入，同一Provider共享准入和并发槽。
mod invoke;
use super::*;
use magumu_agent::execution::{CallFailure, ControlState};
use magumu_agent::model::Request;
use tokio_util::sync::CancellationToken;

/// 第三方计数能力接收中立输入；旧wire投影由外围桥持有。
pub struct Counter(pub Handler<CountingInput, u64>);
#[component_interface(
    namespace = "model",
    name = "counter",
    version = 1,
    portable
)]
impl Counter {
    pub async fn count(
        &self,
        context: CallContext,
        input: CountingInput,
    ) -> composition_compat::Result<CallResult<u64>> {
        (self.0)(context, input).await
    }
}
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "model.provider_binding", version = 1)]
pub struct ProviderBinding {
    pub backend: ServiceRef<Model>,
    pub counter: ServiceRef<Counter>,
    pub admission: ServiceRef<Admission>,
}
struct Shared {
    provider: ProviderSettings,
    descriptor: crate::Descriptor,
    retry: crate::retry::CompiledPolicy,
    quota: Rc<tokio::sync::Semaphore>,
    audit: Option<crate::network_audit::Client>,
    exhaustion_metadata: bool,
}
/// 一个Provider一个工厂实例，所有第三方模型复用其并发槽。
pub struct ProviderFactory(Rc<Shared>);
impl ProviderFactory {
    pub fn new(
        provider: ProviderSettings,
        descriptor: crate::Descriptor,
        exhaustion_metadata: bool,
        audit: Option<crate::network_audit::Client>,
    ) -> Result<Self> {
        provider.validate()?;
        descriptor.validate()?;
        crate::settings::descriptor::validate_value(
            "model.options",
            &descriptor.options,
            &provider.options,
        )?;
        for model in &provider.models {
            crate::settings::descriptor::validate_value(
                "model.parameters",
                &descriptor.parameters,
                &model.parameters,
            )?;
        }
        let retry = crate::retry::CompiledPolicy::new(&provider.retry)?;
        let quota =
            Rc::new(tokio::sync::Semaphore::new(provider.max_concurrent));
        Ok(Self(Rc::new(Shared {
            provider,
            descriptor,
            retry,
            quota,
            audit,
            exhaustion_metadata,
        })))
    }
}
#[component_interface(
    namespace = "model",
    name = "provider_factory",
    version = 1,
    portable
)]
impl ProviderFactory {
    pub fn describe(&self) -> composition_compat::Result<Data> {
        Data::from_json(serde_json::to_value(&self.0.descriptor).map_err(
            |_| {
                composition_compat::Error::InvalidOperation(
                    "第三方模型能力投影失败".into(),
                )
            },
        )?)
    }
    pub fn bind(
        &self,
        context: CallContext,
        model: String,
        bindings: ProviderBinding,
    ) -> composition_compat::Result<CallResult<ServiceRef<Model>>> {
        let Some(settings) = self
            .0
            .provider
            .models
            .iter()
            .find(|settings| settings.name == model)
        else {
            return Ok(Err(Error::NoAvailableModel.into_call_failure()));
        };
        let bound = Rc::new(Bound {
            shared: self.0.clone(),
            settings: settings.clone(),
            bindings,
        });
        let service = Model(Rc::new(move |context, input| {
            let bound = bound.clone();
            Box::pin(async move { bound.generate(context, input).await })
        }));
        Ok(Ok(ServiceRef::new(context.publish(Rc::new(service))?)?))
    }
    pub async fn count(
        &self,
        context: CallContext,
        counter: ServiceRef<Counter>,
        input: CountingInput,
    ) -> composition_compat::Result<CallResult<u64>> {
        CounterClient::new(counter.object, context)?
            .count(input)
            .await
    }
}
struct Bound {
    shared: Rc<Shared>,
    settings: crate::ModelSettings,
    bindings: ProviderBinding,
}
impl Bound {
    async fn generate(
        &self,
        context: CallContext,
        (request, observer, control): magumu_agent::interfaces::Generate,
    ) -> composition_compat::Result<CallResult<()>> {
        let request_context = context.clone();
        let request_control = control.clone();
        super::control::controlled(&context, &control, |cancel| async move {
            self.run(
                &request_context,
                &request,
                observer,
                &request_control,
                &cancel,
            )
            .await
        })
        .await
    }
    async fn run(
        &self,
        context: &CallContext,
        request: &Request,
        observer: ServiceRef<magumu_agent::interfaces::Observer>,
        control: &Control,
        cancel: &CancellationToken,
    ) -> CallResult<()> {
        super::provider::validate_request(&self.settings, request)
            .map_err(Error::into_call_failure)?;
        if !self.shared.descriptor.capabilities.tools
            && !request.tools.is_empty()
        {
            return Err(Error::InvalidArguments("Adapter拒绝工具调用".into())
                .into_call_failure());
        }
        if let Some(thinking) =
            crate::settings::ThinkingMetadata::from_core(&request.thinking)
                .map_err(Error::into_call_failure)?
            && !self
                .shared
                .descriptor
                .capabilities
                .thinking
                .contains(&thinking)
        {
            return Err(Error::ThinkingUnsupported {
                model: self.shared.provider.model_id(&self.settings),
                level: thinking,
            }
            .into_call_failure());
        }
        let admission = AdmissionClient::new(
            self.bindings.admission.object.clone(),
            context.clone(),
        )
        .map_err(CallFailure::managed)?;
        let mut failures = Vec::new();
        let mut logical = None;
        let mut attempt = 1u64;
        loop {
            // 稳定审计和准入 wire 保留 u32；策略计数独立使用 u64。
            let ordinal = attempt.min(u64::from(u32::MAX)) as u32;
            if cancel.is_cancelled()
                || control
                    .status(context)
                    .await
                    .map_err(CallFailure::managed)?
                    != ControlState::Running
            {
                return Err(CallFailure::cancelled());
            }
            let permit = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(CallFailure::cancelled()),
                permit = self.shared.quota.acquire() => permit.map_err(|_| {
                    Error::Protocol("Provider并发槽关闭".into())
                        .into_call_failure()
                })?,
            };
            let mut audit = admission
                .admit(
                    Attempt {
                        model: self.shared.provider.model_id(&self.settings),
                        request: request.id.clone(),
                        ordinal,
                    },
                    control.clone(),
                )
                .await
                .map_err(CallFailure::managed)??;
            audit.attempt = ordinal;
            audit.request = Some(*logical.get_or_insert_with(|| {
                audit
                    .request
                    .unwrap_or_else(crate::network_audit::next_request)
            }));
            if cancel.is_cancelled() {
                return Err(CallFailure::cancelled());
            }
            let (result, published) = crate::network_audit::correlate(
                audit.clone(),
                invoke::invoke(
                    context,
                    &self.bindings.backend,
                    request,
                    observer.clone(),
                    control.clone(),
                ),
            )
            .await;
            drop(permit);
            let Err(failure) = result else { return Ok(()) };
            let Some(error) = Error::from_call_failure(&failure) else {
                return Err(failure);
            };
            super::generate::record_failure(&mut failures, &error);
            let decision = self.shared.retry.select(&error, published);
            let scheduled = decision.as_ref().is_some_and(|decision| {
                decision.policy.max_attempts.is_none_or(|max| attempt < max)
            });
            let delay =
                decision
                    .as_ref()
                    .filter(|_| scheduled)
                    .map_or(0, |decision| {
                        super::generate::retry_delay(
                            &error,
                            decision.policy,
                            attempt,
                        )
                    });
            if let Some(client) = &self.shared.audit {
                client
                    .retry(
                        &audit,
                        crate::network_audit::RetryDecision {
                            scheduled,
                            published,
                            delay_ms: delay,
                        },
                    )
                    .await
                    .map_err(Error::into_call_failure)?;
            }
            if !scheduled {
                return Err(super::generate::exhausted(
                    error,
                    self.shared.exhaustion_metadata,
                    failures,
                    published,
                )
                .into_call_failure());
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(CallFailure::cancelled()),
                _ = tokio::time::sleep(
                    std::time::Duration::from_millis(delay),
                ) => {},
            }
            attempt = attempt.saturating_add(1);
        }
    }
}

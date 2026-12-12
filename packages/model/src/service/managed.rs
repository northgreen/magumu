//! 第三方API对象通过中立内核能力接入，同一Provider共享准入和并发槽。
mod invoke;
use super::*;
use crate::input_feedback::InputTokenFeedback;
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
    /// 在传入的受管调用上下文中计算输入 token 数，保留处理器的显式失败。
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
/// 第三方模型绑定所需的中立能力，由调用方显式授予。
pub struct ProviderBinding {
    /// 实际执行生成的内核 Model 能力。
    pub backend: ServiceRef<Model>,
    /// 接收中立输入并返回 token 数的计数能力。
    pub counter: ServiceRef<Counter>,
    /// 首次及每次重试前检查执行身份、预算和冻结状态的准入能力。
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
    /// 离线校验配置、能力描述及 options/parameters Schema，编译重试规则并创建共享并发槽。
    /// `exhaustion_metadata` 控制耗尽时是否携带失败见证；`audit` 可省略。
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
    /// 离线返回冻结的 Adapter 能力和参数 Schema 的中立数据表示。
    pub fn describe(&self) -> composition_compat::Result<Data> {
        Data::from_json(serde_json::to_value(&self.0.descriptor).map_err(
            |_| {
                composition_compat::Error::InvalidOperation(
                    "第三方模型能力投影失败".into(),
                )
            },
        )?)
    }
    /// 查找 Provider 内的模型名称，并在当前 `CallContext` 所属 Scope 发布绑定的 Model。
    /// 后续生成使用实际调用上下文派生的能力；名称缺失返回 `NoAvailableModel`。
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
    /// 使用传入上下文创建受管 Counter 客户端并转发计数，返回 token 数。
    /// 此入口沿调用方的实际 Scope 运行，复用显式传入的计数能力。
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
            // 外层拥有完整Provider策略；HTTP边缘单次调用不重置首错或序号。
            let current = crate::failover::AttemptFailure::from_error(&error);
            let first = failures.first().expect("已记录首次尝试失败");
            tracing::warn!(
                event = "provider_attempt_failed",
                attempt,
                error_kind = current.kind.as_str(),
                http_status = current.status,
                first_error_kind = first.kind.as_str(),
                first_http_status = first.status,
                timeout_ms = current.timeout_ms,
                "Provider尝试失败"
            );
            let decision =
                self.shared.retry.select(&error, published).filter(|_| {
                    InputTokenFeedback::from_error(&error).is_none()
                });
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
            tracing::info!(
                event = "provider_retry_scheduled",
                rule_id = decision
                    .as_ref()
                    .and_then(|decision| decision.rule_id)
                    .unwrap_or("default"),
                attempt,
                delay_ms = delay,
                "尚未发布事件，按Provider策略退避"
            );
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

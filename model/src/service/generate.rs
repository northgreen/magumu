//! 绑定能力驱动的Provider内重试；冻结输入保持原值，退避释放并发槽。
use super::*;
use crate::projection::PreparedInput;
use magumu_agent::execution::{CallFailure, ControlState};
use magumu_agent::interfaces::{Generate, ObserverClient};
use tokio_util::sync::CancellationToken;

pub(super) struct Bound {
    pub catalog: Rc<Catalog>,
    pub model: String,
    pub bindings: Bindings,
}
impl Bound {
    pub(super) async fn generate(
        &self,
        context: CallContext,
        (request, observer, control): Generate,
    ) -> composition_compat::Result<CallResult<()>> {
        let request_context = context.clone();
        let request_control = control.clone();
        super::control::controlled(&context, &control, |cancel| async move {
            self.run(
                &request_context,
                request,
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
        request: magumu_agent::model::Request,
        observer: ServiceRef<magumu_agent::interfaces::Observer>,
        control: &Control,
        cancel: &CancellationToken,
    ) -> CallResult<()> {
        let entry = self
            .catalog
            .entries
            .get(&self.model)
            .expect("open边界已冻结模型身份");
        let input = entry.input(&request).map_err(Error::into_call_failure)?;
        let observer = ObserverClient::new(observer.object, context.clone())
            .map_err(CallFailure::managed)?;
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
            if cancel.is_cancelled() {
                return Err(CallFailure::cancelled());
            }
            let status = control
                .status(context)
                .await
                .map_err(CallFailure::managed)?;
            if status != ControlState::Running {
                return Err(CallFailure::cancelled());
            }
            tracing::debug!(
                event = "provider_waiting",
                attempt = ordinal,
                "等待Provider并发槽"
            );
            let permit = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(CallFailure::cancelled()),
                permit = entry.quota.acquire() => permit.map_err(|_| {
                    Error::Protocol("Provider并发槽已关闭".into())
                        .into_call_failure()
                })?,
            };
            // 准入有自身Control；已接受调用须完整返回，再核对本地取消。
            let mut audit = admission
                .admit(
                    Attempt {
                        model: self.model.clone(),
                        request: request.id.clone(),
                        ordinal,
                    },
                    control.clone(),
                )
                .await
                .map_err(CallFailure::managed)??;
            audit.attempt =
                audit.attempt.saturating_add(ordinal - 1).max(ordinal);
            audit.request = Some(*logical.get_or_insert_with(|| {
                audit
                    .request
                    .unwrap_or_else(crate::network_audit::next_request)
            }));
            if cancel.is_cancelled() {
                return Err(CallFailure::cancelled());
            }
            let result = self
                .attempt(
                    entry,
                    context,
                    input.clone(),
                    &observer,
                    &audit,
                    cancel,
                )
                .await
                .map_err(Error::into_call_failure)?;
            drop(permit);
            if matches!(&result.result, Err(Error::NetworkAuditAfterSend)) {
                return Err(Error::NetworkAuditAfterSend.into_call_failure());
            }
            // begin 失败没有可追加重试决定的审计记录，保留发送前错误。
            if matches!(&result.result, Err(Error::NetworkAuditBeforeSend)) {
                return Err(Error::NetworkAuditBeforeSend.into_call_failure());
            }
            if let Some(error) = result.observer_failure {
                return Err(error);
            }
            let Err(error) = result.result else {
                return Ok(());
            };
            record_failure(&mut failures, &error);
            let decision = entry.retry.select(&error, result.published);
            let scheduled = decision.as_ref().is_some_and(|decision| {
                decision.policy.max_attempts.is_none_or(|max| attempt < max)
            });
            let delay = decision
                .as_ref()
                .filter(|_| scheduled)
                .map_or(0, |decision| {
                    retry_delay(&error, decision.policy, attempt)
                });
            if let Some(client) = &self.catalog.audit {
                client
                    .retry(
                        &audit,
                        crate::network_audit::RetryDecision {
                            scheduled,
                            published: result.published,
                            delay_ms: delay,
                        },
                    )
                    .await
                    .map_err(Error::into_call_failure)?;
            }
            if !scheduled {
                return Err(exhausted(
                    error,
                    entry.failover,
                    failures,
                    result.published,
                )
                .into_call_failure());
            }
            tracing::info!(
                event = "provider_retry_scheduled",
                rule_id = decision
                    .as_ref()
                    .and_then(|d| d.rule_id)
                    .unwrap_or("default"),
                attempt = ordinal,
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
    async fn attempt(
        &self,
        entry: &provider::Entry,
        context: &CallContext,
        mut input: PreparedInput,
        observer: &ObserverClient,
        audit: &crate::AuditLink,
        cancel: &CancellationToken,
    ) -> Result<attempt::AttemptResult> {
        let count = entry.count(&input)?;
        let payloads = crate::attachments::Payloads::prepare(
            context,
            self.bindings.attachments.as_ref(),
            &input.messages,
            cancel,
        )
        .await?;
        input.audit = Some(audit.clone());
        let protocol = entry.protocol.with_payloads(payloads);
        let mut result = attempt::run(
            protocol.transport(),
            input,
            observer,
            context,
            cancel,
        )
        .await;
        entry
            .calibration
            .borrow_mut()
            .observe(count, std::mem::take(&mut result.sample));
        Ok(result)
    }
}
pub(super) fn exhausted(
    error: Error,
    failover: bool,
    failures: Vec<crate::failover::AttemptFailure>,
    published: bool,
) -> Error {
    if failover
        && !published
        && failures.iter().all(|failure| {
            matches!(
                failure.kind.as_str(),
                "ModelTimeout" | "ModelTransport" | "ModelHttp"
            ) && !matches!(failure.status, Some(401 | 403))
        })
    {
        return Error::ProviderExhausted {
            failures,
            published,
        };
    }
    error
}
/// 长寿请求保留有界诊断，同时保留每一种影响 failover 的分类。
pub(super) fn record_failure(
    failures: &mut Vec<crate::failover::AttemptFailure>,
    error: &Error,
) {
    let summary = crate::failover::AttemptFailure::from_error(error);
    if failures.len() < 10 || !failures.contains(&summary) {
        failures.push(summary);
    }
}
pub(super) fn retry_delay(
    error: &Error,
    policy: &crate::RetryPolicy,
    attempt: u64,
) -> u64 {
    crate::retry::delay(error, policy, attempt)
}

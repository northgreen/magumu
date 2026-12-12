//! 绑定能力驱动的Provider内重试；冻结输入保持原值，退避释放并发槽。
use super::*;
use crate::input_feedback::InputTokenFeedback;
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
        execution_event("generate");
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
            // 离线计数保留可用；准入在实际发送流程内复核共享校准。
            let count =
                entry.count(&input).map_err(Error::into_call_failure)?;
            entry
                .validate_input_limit(&count)
                .map_err(Error::into_call_failure)?;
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
            let decision = entry
                .retry
                .select(&error, result.published)
                .filter(|_| InputTokenFeedback::from_error(&error).is_none());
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
        entry.validate_input_limit(&count)?;
        let payloads = crate::attachments::Payloads::prepare(
            context,
            self.bindings.attachments.as_ref(),
            &input.messages,
            cancel,
        )
        .await?;
        // 附件获取也可能等待；发送前沿同一个冻结快照复核限制。
        entry.validate_input_limit(&count)?;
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
        let mut calibration = entry.calibration.lock().expect("模型校准锁");
        let feedback = result
            .result
            .as_ref()
            .err()
            .and_then(InputTokenFeedback::from_error);
        if let Some(feedback) = feedback
            && result.observer_failure.is_none()
            && !result.published
            && !cancel.is_cancelled()
        {
            calibration.observe_rejection(count, feedback);
        } else {
            calibration.observe(count, std::mem::take(&mut result.sample));
        }
        Ok(result)
    }
}
pub(super) fn exhausted(
    error: Error,
    failover: bool,
    failures: Vec<crate::failover::AttemptFailure>,
    published: bool,
) -> Error {
    if InputTokenFeedback::from_error(&error).is_some() {
        return error;
    }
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
/// 固定上限只约束失败采样，与实际重试次数独立。
const FAILURE_SAMPLES: usize = 10;

/// 保留首末失败，以及足以阻止错误转移的历史见证。
pub(super) fn record_failure(
    failures: &mut Vec<crate::failover::AttemptFailure>,
    error: &Error,
) {
    let summary = crate::failover::AttemptFailure::from_error(error);
    if failures.len() < FAILURE_SAMPLES {
        failures.push(summary);
        return;
    }
    let last = FAILURE_SAMPLES - 1;
    if failures[..last]
        .iter()
        .all(crate::failover::AttemptFailure::allows_timeout_transfer)
        && !failures[last].allows_timeout_transfer()
    {
        // 唯一非超时见证不能随末项更新而丢失。
        failures[last - 1] = failures[last].clone();
    }
    failures[last] = summary;
}
pub(super) fn retry_delay(
    error: &Error,
    policy: &crate::RetryPolicy,
    attempt: u64,
) -> u64 {
    crate::retry::delay(error, policy, attempt)
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use proptest::prelude::*;

    fn error(index: usize, non_timeout: Option<usize>) -> Error {
        if non_timeout == Some(index) {
            Error::ModelHttp {
                status: 503,
                code: None,
                message: "busy".into(),
                retry_after_ms: None,
            }
        } else {
            Error::ModelTimeout {
                phase: crate::ModelTimeoutPhase::ResponseHeaders,
                timeout_ms: index as u64 + 1,
            }
        }
    }

    proptest! {
        #[test]
        fn unique_failures_keep_fixed_storage_and_endpoints(
            count in 11usize..512, published in any::<bool>(),
        ) {
            let mut failures = Vec::new();
            for index in 0..count {
                record_failure(&mut failures, &error(index, None));
            }
            prop_assert_eq!(failures.len(), FAILURE_SAMPLES);
            prop_assert_eq!(failures[0].timeout_ms, Some(1));
            prop_assert_eq!(failures.last().unwrap().timeout_ms,
                Some(count as u64));
            let exhausted = Error::ProviderExhausted { failures, published };
            prop_assert_eq!(crate::failover::eligible(&exhausted), !published);
        }

        #[test]
        fn bounded_samples_preserve_any_non_timeout_witness(
            count in 11usize..512, offset in any::<usize>(),
        ) {
            let non_timeout = Some(offset % count);
            let mut failures = Vec::new();
            for index in 0..count {
                record_failure(&mut failures, &error(index, non_timeout));
            }
            prop_assert_eq!(failures.len(), FAILURE_SAMPLES);
            prop_assert_eq!(&failures[0],
                &crate::failover::AttemptFailure::from_error(
                    &error(0, non_timeout)));
            prop_assert_eq!(failures.last().unwrap(),
                &crate::failover::AttemptFailure::from_error(
                    &error(count - 1, non_timeout)));
            let exhausted = Error::ProviderExhausted {
                failures, published: false,
            };
            prop_assert!(!crate::failover::eligible(&exhausted));
        }
    }
}

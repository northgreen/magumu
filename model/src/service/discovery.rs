//! 显式发现入口复用Provider配额、凭据缓存和逐页受管准入。
use super::*;
use crate::discovery::{Candidates, protocol::Request};
use magumu_agent::execution::{CallFailure, ControlState};
use std::cell::RefCell;

pub(super) async fn discover(
    factory: &Factory,
    context: CallContext,
    provider: String,
    admission: ServiceRef<Admission>,
    control: Control,
    attempt: u32,
) -> composition_compat::Result<CallResult<Candidates>> {
    if !(1..=10).contains(&attempt) {
        return Ok(Err(Error::InvalidArguments("发现尝试序号范围无效".into())
            .into_call_failure()));
    }
    let request_context = context.clone();
    let request_control = control.clone();
    super::control::controlled(&context, &control, |cancel| async move {
        let context = request_context;
        let control = request_control;
        let provider = factory
            .0
            .providers
            .iter()
            .find(|value| value.name == provider)
            .ok_or_else(|| {
                Error::Configuration("发现Provider身份未知".into())
                    .into_call_failure()
            })?;
        let settings = provider.discovery.clone().ok_or_else(|| {
            Error::Configuration("Provider尚未启用发现".into())
                .into_call_failure()
        })?;
        let quota = factory
            .0
            .quotas
            .get(&provider.name)
            .expect("已校验Provider配额");
        let _permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(CallFailure::cancelled()),
            permit = quota.acquire() => permit.map_err(|_| {
                Error::Protocol("Provider并发槽关闭".into())
                    .into_call_failure()
            })?,
        };
        let client = AdmissionClient::new(admission.object, context.clone())
            .map_err(CallFailure::managed)?;
        let request = Request {
            provider: provider.name.clone(),
            provider_endpoint: provider.endpoint.clone(),
            settings,
            api_key_env: provider.api_key_env.clone(),
            api_key: provider.api_key.clone(),
            timeouts: provider.timeouts.clone(),
        };
        let logical = crate::network_audit::next_request();
        let ordinal = attempt;
        let rejected = Rc::new(RefCell::new(None));
        let saved = rejected.clone();
        let result =
            crate::discovery::http::discover_audited(
                request,
                factory.0.audit.as_ref(),
                &cancel,
                |page| {
                    let client = client.clone();
                    let control = control.clone();
                    let context = context.clone();
                    let cancel = cancel.clone();
                    let saved = saved.clone();
                    async move {
                        let admitted =
                            async {
                                if cancel.is_cancelled()
                                    || control
                                        .status(&context)
                                        .await
                                        .map_err(CallFailure::managed)?
                                        != ControlState::Running
                                {
                                    return Err(CallFailure::cancelled());
                                }
                                client.admit(Attempt {
                            model: format!("{}/discovery", provider.name),
                            request: format!("discovery-{logical}/page/{page}"),
                            ordinal,
                        }, control).await.map_err(CallFailure::managed)?
                            }
                            .await;
                        match admitted {
                            Ok(mut audit) => {
                                audit.request =
                                    Some(crate::network_audit::next_request());
                                audit.attempt = ordinal;
                                Ok(audit)
                            }
                            Err(failure) => {
                                let error = Error::from_call_failure(&failure)
                                    .unwrap_or_else(|| {
                                        Error::Protocol(
                                            "发现逐页准入拒绝".into(),
                                        )
                                    });
                                saved.replace(Some(failure));
                                Err(error)
                            }
                        }
                    }
                },
            )
            .await;
        if let Some(failure) = rejected.borrow_mut().take() {
            return Err(failure);
        }
        result.map_err(Error::into_call_failure)
    })
    .await
}

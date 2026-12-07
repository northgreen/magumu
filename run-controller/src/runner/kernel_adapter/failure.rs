//! 领域错误保留类型及调用身份；缓存仅覆盖本次Run的wire往返。
use crate::Error;
use composition_compat::Data;
use magumu_agent::{CallFailure, FailureKind, InvocationId};
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct Failures {
    values: RefCell<Vec<(Option<InvocationId>, Error)>>,
}
impl Failures {
    pub fn encode(
        &self,
        error: Error,
        invocation: Option<InvocationId>,
    ) -> CallFailure {
        let kind = match &error {
            Error::Cancelled => FailureKind::Cancelled,
            Error::RequestInterrupted => FailureKind::Interrupted,
            Error::ModelHttp { status, .. } => FailureKind::Http {
                status: u64::from(*status),
            },
            Error::ModelTimeout { phase, .. } => FailureKind::Timeout {
                phase: format!("{phase:?}"),
            },
            Error::Protocol(_) => FailureKind::Protocol,
            Error::Io(_) => FailureKind::Storage,
            Error::Interrupted => FailureKind::Closed,
            _ => FailureKind::Provider,
        };
        let mut values = self.values.borrow_mut();
        let token = values.len() as u64;
        values.push((invocation.clone(), error.clone()));
        let wire = serde_json::to_value(&error)
            .ok()
            .and_then(|value| Data::from_json(value).ok());
        let payload = Data::Map(std::collections::BTreeMap::from([
            ("token".into(), Data::Unsigned(token)),
            ("error".into(), wire.unwrap_or(Data::Null)),
        ]));
        CallFailure {
            invocation,
            kind,
            domain: "magumu.run_controller".into(),
            code: error.kind().into(),
            message: error.to_string().into(),
            payload: Box::new(payload),
        }
    }
    pub fn decode(&self, failure: &CallFailure) -> Error {
        if failure.domain == "magumu.run_controller" {
            let mut payload: &Data = failure.payload.as_ref();
            while let Data::Map(fields) = payload {
                if let Some(inner) = fields.get("provider_payload") {
                    payload = inner;
                    continue;
                }
                if let Some(Data::Unsigned(token)) = fields.get("token")
                    && let Some((invocation, error)) =
                        self.values.borrow().get(*token as usize)
                    && invocation == &failure.invocation
                {
                    return error.clone();
                }
                return Error::Protocol("领域错误回执的调用身份失配".into());
            }
            return Error::Protocol("领域错误回执缺少wire信封".into());
        }
        if failure.kind == FailureKind::Cancelled {
            return Error::Cancelled;
        }
        match failure.code.as_str() {
            "unknown_tool" => crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::HardBoundary,
                0,
            ),
            "model_length" | "model_content_filter" | "model_error" => {
                let reason = match failure.code.as_str() {
                    "model_length" => crate::StopReason::Length,
                    "model_content_filter" => crate::StopReason::ContentFilter,
                    _ => crate::StopReason::Error,
                };
                crate::ModelFinish {
                    reason,
                    raw_reason: None,
                }
                .error()
                .expect("abnormal finish has a domain error")
            }
            _ => Error::Protocol(format!(
                "内核失败 {}:{}：{}",
                failure.domain, failure.code, failure.message,
            )),
        }
    }
}
use crate::PermissionDeniedExt;

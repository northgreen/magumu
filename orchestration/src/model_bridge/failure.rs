use crate::{Error, ModelTimeoutPhase};
use magumu_model::{Failure, ModelTimeoutPhase as Phase};

pub(crate) fn phase(value: Phase) -> ModelTimeoutPhase {
    match value {
        Phase::Connect => ModelTimeoutPhase::Connect,
        Phase::ResponseHeaders => ModelTimeoutPhase::ResponseHeaders,
        Phase::ResponseBody => ModelTimeoutPhase::ResponseBody,
    }
}
fn credential(
    value: magumu_model::credentials::CredentialFailure,
) -> crate::credentials::CredentialFailure {
    use crate::credentials::CredentialFailure as Old;
    use magumu_model::credentials::CredentialFailure as New;
    match value {
        New::RegistryFull => Old::RegistryFull,
        New::MissingEnvironment => Old::MissingEnvironment,
        New::InvalidValue => Old::InvalidValue,
        New::Spawn => Old::Spawn,
        New::Exit => Old::Exit,
        New::OutputLimit => Old::OutputLimit,
        New::Timeout => Old::Timeout,
        New::Read => Old::Read,
    }
}
impl From<Failure> for Error {
    fn from(value: Failure) -> Self {
        match value {
            Failure::Credential(value) => Self::Credential(credential(value)),
            Failure::Configuration(value) => Self::Configuration(value),
            Failure::NoAvailableModel => Self::NoAvailableModel,
            Failure::HttpBodyLimit { limit } => {
                Self::Protocol(format!("HTTP响应超过{limit}字节"))
            }
            Failure::NetworkAuditBeforeSend => Self::NetworkAuditBeforeSend,
            Failure::NetworkAuditAfterSend => Self::NetworkAuditAfterSend,
            Failure::InvalidArguments(value) => Self::InvalidArguments(value),
            Failure::Cancelled => Self::Cancelled,
            Failure::Model(value) => Self::Model(value),
            Failure::ModelIncomplete { reason } => {
                Self::ModelIncomplete { reason }
            }
            Failure::ModelTransport { phase: value } => Self::ModelTransport {
                phase: phase(value),
            },
            Failure::ModelTimeout {
                phase: value,
                timeout_ms,
            } => Self::ModelTimeout {
                phase: phase(value),
                timeout_ms,
            },
            Failure::ModelHttp {
                status,
                code,
                message,
                retry_after_ms,
            } => Self::ModelHttp {
                status,
                code,
                message,
                retry_after_ms,
            },
            Failure::ProviderExhausted {
                failures,
                published,
            } => {
                let failures = failures
                    .into_iter()
                    .map(|value| {
                        crate::model_selection::failover::AttemptFailure {
                            kind: value.kind,
                            status: value.status,
                            phase: value.phase.map(phase),
                            timeout_ms: value.timeout_ms,
                        }
                    })
                    .collect();
                Self::ProviderExhausted {
                    failures,
                    published,
                }
            }
            Failure::ThinkingUnsupported { model, level } => {
                Self::ThinkingUnsupported {
                    model,
                    level: super::settings::old_thinking(level),
                }
            }
            Failure::Io(value) => Self::Io(value),
            Failure::Protocol(value) => Self::Protocol(value),
        }
    }
}

//! 按错误枚举匹配受管失败；说明文本仅供展示。
use crate::execution::{CallFailure, FailureKind};
use composition_compat::{Data, Error};
use std::collections::BTreeMap;

pub(crate) fn classify(error: Error) -> CallFailure {
    let message = error.to_string();
    let (kind, code, payload) = match error {
        Error::CapabilityRevoked => (
            FailureKind::CapabilityRevoked,
            "capability_revoked",
            Data::Null,
        ),
        Error::RevisionConflict { expected, actual } => {
            revision(expected, actual)
        }
        Error::Closed => (FailureKind::Closed, "closed", Data::Null),
        Error::Busy => (FailureKind::Provider, "busy", Data::Null),
        Error::PayloadTooLarge => {
            (FailureKind::Contract, "payload_too_large", Data::Null)
        }
        Error::Core(error) => return core(error),
        Error::Committed { instance, detail } => (
            FailureKind::Provider,
            "committed_cleanup_failure",
            map([
                ("instance", Data::Unsigned(instance)),
                ("detail", Data::String(detail)),
            ]),
        ),
        Error::NativeAbi(status) => (
            FailureKind::Contract,
            "native_abi",
            Data::Integer(status.into()),
        ),
        Error::NativeProtocol(value) => contract("native_protocol", value),
        Error::NativeRemote(value) => {
            (FailureKind::Provider, "native_remote", Data::String(value))
        }
        Error::UnsupportedAbi(value) => (
            FailureKind::Contract,
            "unsupported_abi",
            Data::Unsigned(value.into()),
        ),
        Error::InvalidOperation(value) => contract("invalid_operation", value),
        Error::UnknownBackend(value) => contract("unknown_backend", value),
        Error::UnknownInterface(value) => contract("unknown_interface", value),
        Error::Duplicate(value) => contract("duplicate", value),
        Error::InvalidDefinition(value) => {
            contract("invalid_definition", value)
        }
        Error::ValueType(value) => contract("value_type", value.into()),
        Error::Script(value) => {
            (FailureKind::Provider, "script", Data::String(value))
        }
        Error::Panicked(value) => {
            (FailureKind::Provider, "panicked", Data::String(value))
        }
        Error::ResidualEffects(value) => (
            FailureKind::Provider,
            "residual_effects",
            Data::Unsigned(value as u64),
        ),
        Error::InvalidContract(value) => contract("invalid_contract", value),
        Error::ContractMismatch(value) => contract("contract_mismatch", value),
        Error::UnknownMethod(value) => contract("unknown_method", value),
        Error::InvalidValue { path, expected } => (
            FailureKind::Contract,
            "invalid_value",
            map([
                ("path", Data::String(path)),
                ("expected", Data::String(expected)),
            ]),
        ),
    };
    CallFailure {
        invocation: None,
        kind,
        domain: "composition.compat".into(),
        code: code.into(),
        message: message.into(),
        payload: Box::new(payload),
    }
}
fn core(error: composition_core::Error) -> CallFailure {
    use composition_core::Error as Core;
    let message = error.to_string();
    let (kind, code, payload) = match error {
        Core::RevisionConflict { expected, actual } => {
            revision(expected, actual)
        }
        Core::RuntimeClosed => {
            (FailureKind::Closed, "runtime_closed", Data::Null)
        }
        Core::StaleActivation => {
            (FailureKind::Cancelled, "stale_activation", Data::Null)
        }
        Core::TargetChanged => {
            (FailureKind::Cancelled, "target_changed", Data::Null)
        }
        Core::InvalidParent => {
            (FailureKind::Ownership, "invalid_parent", Data::Null)
        }
        Core::CleanupFailed(detail) => (
            FailureKind::Provider,
            "cleanup_failed",
            Data::String(detail),
        ),
        Core::TaskPanicked(detail) => {
            (FailureKind::Provider, "task_panicked", Data::String(detail))
        }
        Core::ActivationFailed(detail) => (
            FailureKind::Provider,
            "activation_failed",
            Data::String(detail),
        ),
        Core::UndeclaredAccess(name) => {
            contract("undeclared_access", name.into())
        }
        Core::InactiveAccess(name) => (
            FailureKind::Cancelled,
            "inactive_access",
            Data::String(name.into()),
        ),
        Core::InvalidDiscoveryBatch => {
            contract("invalid_discovery_batch", String::new())
        }
        Core::UndeclaredProvision(name) => {
            contract("undeclared_provision", name.into())
        }
        Core::ProviderConflict(name) => {
            contract("provider_conflict", name.into())
        }
        Core::TypeMismatch(name) => contract("type_mismatch", name.into()),
        Core::UnknownFiber(id) => contract("unknown_fiber", format!("{id:?}")),
        Core::NotRemovable(id) => (
            FailureKind::Provider,
            "not_removable",
            Data::String(format!("{id:?}")),
        ),
        Core::TransitionStalled(_) => (
            FailureKind::Timeout {
                phase: "core_transition".into(),
            },
            "transition_stalled",
            Data::Null,
        ),
        Core::Faulted(_) => (FailureKind::Provider, "faulted", Data::Null),
        _ => (FailureKind::Contract, "core_error", Data::Null),
    };
    CallFailure {
        invocation: None,
        kind,
        domain: "composition.core".into(),
        code: code.into(),
        message: message.into(),
        payload: Box::new(payload),
    }
}
fn revision(expected: u64, actual: u64) -> (FailureKind, &'static str, Data) {
    (
        FailureKind::Conflict,
        "revision_conflict",
        map([
            ("expected", Data::Unsigned(expected)),
            ("actual", Data::Unsigned(actual)),
        ]),
    )
}
fn contract(
    code: &'static str,
    value: String,
) -> (FailureKind, &'static str, Data) {
    (FailureKind::Contract, code, Data::String(value))
}
fn map<const N: usize>(entries: [(&str, Data); N]) -> Data {
    Data::Map(
        entries
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect::<BTreeMap<_, _>>(),
    )
}

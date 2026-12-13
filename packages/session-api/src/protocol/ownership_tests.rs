//! 合同归属侧验证字段可移植性和有类型键的重复拒绝。
use super::*;

#[test]
fn source_window_failures_preserve_typed_reason_and_wire_version() {
    for error in [
        Error::Recovery(crate::RecoveryError::MissingSource),
        Error::Recovery(crate::RecoveryError::SourceDeleted),
        Error::SourceWindowRebuildRequired(
            crate::MaterializationReason::BudgetPressure,
        ),
    ] {
        let encoded = error.clone().into_value().unwrap();
        assert_eq!(Error::from_value(encoded).unwrap(), error);
        assert!(matches!(
            error.kind(),
            "Recovery" | "SourceWindowRebuildRequired"
        ));
    }
}

#[test]
fn rename_contract_roundtrips_through_action_and_command() {
    let action = crate::collaboration::Action::Rename {
        group: 7,
        revision: 11,
        name: "新群名".into(),
    };
    let restored = crate::collaboration::Action::from_value(
        action.clone().into_value().unwrap(),
    )
    .unwrap();
    assert_eq!(restored, action);
    let command = Command::Collaborate(action.clone());
    let restored = Command::from_value(command.into_value().unwrap()).unwrap();
    match restored {
        Command::Collaborate(restored) => assert_eq!(restored, action),
        other => panic!("预期群动作，收到 {other:?}"),
    }
}

#[test]
fn portable_approval_and_error_use_mapped_wire_fields() {
    fn proven<T: PortableValue>() {}
    proven::<<Option<ApprovalSource> as ProtocolField>::Wire>();
    proven::<<Option<Error> as ProtocolField>::Wire>();
}

#[test]
fn snapshot_keeps_typed_id_keys_and_rejects_duplicates() {
    let mut snapshot = Snapshot::default();
    snapshot
        .approval
        .agents
        .insert(u64::MAX, ApprovalSettings::default());
    let value = snapshot.into_value().unwrap();
    let restored = Snapshot::from_value(value).unwrap();
    assert!(restored.approval.agents.contains_key(&u64::MAX));
    type Map = BTreeMap<Id, ApprovalSettings>;
    let entries = vec![
        (1, ApprovalSettings::default()),
        (1, ApprovalSettings::default()),
    ];
    let wire = entries;
    assert!(<Map as ProtocolField>::from_wire(wire).is_err());
}

#[test]
fn workspace_unavailable_keeps_diagnosis_in_component_and_journal_encodings() {
    use crate::{WorkspaceDiagnostic, WorkspaceFailure, WorkspaceOperation};
    let error = Error::WorkspaceUnavailable(WorkspaceDiagnostic {
        path: "/tmp/失效目录".into(),
        reason: WorkspaceFailure::Missing,
        operation: WorkspaceOperation::OpenWorkspace,
    });
    assert_eq!(error.kind(), "WorkspaceUnavailable");
    let encoded = error.clone().into_value().unwrap();
    assert_eq!(Error::from_value(encoded).unwrap(), error);
    let json = serde_json::to_value(&error).unwrap();
    assert_eq!(json["kind"], "WorkspaceUnavailable");
    assert_eq!(serde_json::from_value::<Error>(json).unwrap(), error);
}

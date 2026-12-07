//! 合同归属侧验证字段可移植性和有类型键的重复拒绝。
use super::*;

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

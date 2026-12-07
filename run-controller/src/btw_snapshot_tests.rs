//! 快照来源重绑定保留回收和墓碑，父来源身份保持原样。
use super::*;
use proptest::prelude::*;

struct DeclaredRead;
impl Tool for DeclaredRead {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        Box::pin(async { Ok(serde_json::json!({})) })
    }
}

#[test]
fn same_named_extension_cannot_claim_verified_builtin_read() {
    let root = tempfile::tempdir().unwrap();
    let builtin = Tools::default();
    let _registrations = builtin
        .builtins_with_attachments(AttachmentStore::new(
            root.path().join("attachments"),
        ))
        .unwrap();
    let spec = builtin
        .snapshot()
        .into_iter()
        .find(|spec| spec.name == "fs.read")
        .unwrap();
    assert!(builtin.verified_read(&spec));
    let external = Tools::default();
    let _registration = external.register(spec, DeclaredRead).unwrap();
    let registered = external.snapshot().pop().unwrap();
    assert!(!external.verified_read(&registered));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn fork_rebinds_local_sources_and_preserves_parent_constraints(
        body in "[a-z一-龥]{1,40}", parent_id in 1u64..1000,
    ) {
        let child_id = parent_id + 1000;
        let mut parent = Session {
            id: parent_id,
            messages: vec![Message::text("user", body.clone()),
                Message::text("assistant", &body)],
            summaries: vec![], context_tokens: 0, context_revision: 1,
            recovery: RecoveryState::default(),
        };
        parent.recovery.synchronize(parent_id, &parent.messages).unwrap();
        let source = parent.recovery.sources[0].reference.clone();
        parent.recovery.reduce(&parent.messages, source.clone(), 1).unwrap();
        parent.recovery.operations[0].status = ProjectionStatus::Applied {
            revision: 1,
        };
        let deleted = parent.recovery.sources[1].reference.message;
        parent.recovery.deleted_sources.push(deleted);
        let mut fork = fork_recovery(&parent, child_id).unwrap();
        fork.synchronize(child_id, &parent.messages).unwrap();
        prop_assert!(fork.sources.iter()
            .all(|entry| entry.reference.session == child_id));
        prop_assert_eq!(fork.operations[0].source.session, child_id);
        prop_assert!(fork.hidden(source.message));
        prop_assert_eq!(fork.deleted_sources, vec![deleted]);
        prop_assert_eq!(parent.recovery.sources[0].reference.session, parent_id);
        prop_assert_eq!(parent.recovery.locate(&source, &parent.messages), Ok(0));
        let mut changed = parent.messages.clone();
        changed[0].content.push('x');
        let changed = Session { messages: changed, ..parent };
        prop_assert!(fork_recovery(&changed, child_id).is_err());
    }
}

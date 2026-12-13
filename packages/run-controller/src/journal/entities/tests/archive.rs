//! 同事务的原文归档与实体检查点回归。
use super::*;
use crate::{Message, RecoveryState, Session};
use magumu_session_api::history::{
    BodyField, HistoryError, HistoryScope, PageBudget,
};
use proptest::prelude::*;

mod upgrade;

fn state(text: &str) -> Snapshot {
    let mut session = Session {
        id: 7,
        messages: vec![Message::text("user", text)],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
        recovery: RecoveryState::default(),
    };
    session.recovery.project.id = "isolated".into();
    magumu_context::synchronize(&mut session).unwrap();
    let mut snapshot = Snapshot::default();
    snapshot.sessions.insert(7, session);
    snapshot
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn checkpoint_and_sources_share_atomic_commit(text in "[a-z中🙂]{1,80}") {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("joint.sqlite");
        let (mut journal, _) = EntityJournal::open(&path).unwrap();
        let old = state(&text);
        journal.commit(&old).unwrap();
        let scope = HistoryScope { project: "isolated".into(), session: 7 };
        let first = journal.history().latest(&scope).unwrap();
        let source = &old.sessions[&7].recovery.sources[0].reference;
        let page = journal.history().read(
            &first, source.message, BodyField::Content, None,
            PageBudget { items: 2, bytes: 4096 },
        ).unwrap();
        prop_assert_eq!(page.bytes, text.as_bytes());
        journal.connection().execute_batch(
            "CREATE TEMP TRIGGER fail_entity BEFORE INSERT ON main.entities
             WHEN new.namespace='notices'
             BEGIN SELECT RAISE(ABORT,'joint rollback'); END;",
        ).unwrap();
        let mut changed = old.clone();
        changed.notices.push("requires commit".into());
        let session = changed.sessions.get_mut(&7).unwrap();
        session.messages.push(Message::text("assistant", "new source"));
        magumu_context::synchronize(session).unwrap();
        prop_assert!(journal.commit(&changed).is_err());
        let current = journal.history().latest(&scope).unwrap();
        prop_assert_eq!(&current, &first);
        let sources = &changed.sessions[&7].recovery.sources;
        let pending = sources[1].reference.message;
        prop_assert!(matches!(journal.history().version(&current, pending),
            Err(HistoryError::MissingSource)));
        prop_assert_eq!(journal.restore().unwrap().notices.len(), 0);
    }
}

//! 同事务的原文归档与实体检查点回归。
use super::*;
use crate::{Message, RecoveryState, Session};
use magumu_session_api::history::{
    BodyField, HistoryError, HistoryScope, PageBudget,
};
use proptest::prelude::*;

mod upgrade;

fn state(text: &str) -> Snapshot {
    let mut snapshot = Snapshot::default();
    snapshot.sessions.insert(7, archived_session(7, text));
    snapshot
}

pub(super) fn archived_session(id: crate::Id, text: &str) -> Session {
    let mut session = Session {
        id,
        messages: vec![Message::text("user", text)],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
        recovery: RecoveryState::default(),
    };
    session.recovery.project.id = "isolated".into();
    magumu_context::synchronize(&mut session).unwrap();
    session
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

#[test]
fn incremental_tail_and_tombstone_roll_back_together() {
    use std::collections::BTreeMap;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("incremental.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let old = state("retained original");
    journal.commit_incremental(&old, &BTreeMap::new()).unwrap();
    let scope = HistoryScope {
        project: "isolated".into(),
        session: 7,
    };
    let first = journal.history().latest(&scope).unwrap();
    let initial_generation = generation(&journal);
    let original = old.sessions[&7].recovery.sources[0].reference.message;

    let mut complete = old.clone();
    complete.sequence += 1;
    let session = complete.sessions.get_mut(&7).unwrap();
    session
        .messages
        .push(Message::text("assistant", "new tail"));
    magumu_context::synchronize(session).unwrap();
    session.recovery.deleted_sources.push(original);
    let appended = session.recovery.sources[1].reference.message;
    let mut tail = complete.clone();
    tail.sessions.get_mut(&7).unwrap().messages.remove(0);

    let bases = BTreeMap::from([(7, 1)]);
    for stale in [BTreeMap::new(), BTreeMap::from([(7, 2)])] {
        let error = journal.commit_incremental(&tail, &stale).unwrap_err();
        assert!(matches!(error, crate::Error::Io(text)
            if text.contains("conflicts with durable entity keys")));
    }
    install_rollback_probe(&journal);
    let error = journal.commit_incremental(&tail, &bases).unwrap_err();
    assert!(matches!(error, crate::Error::Io(text)
        if text.contains("injected incremental rollback")));
    assert_eq!(generation(&journal), initial_generation);
    assert_eq!(journal.history().latest(&scope).unwrap(), first);
    assert_eq!(journal.history().version(&first, original), Ok(1));
    assert_eq!(
        journal.history().version(&first, appended),
        Err(HistoryError::MissingSource)
    );
    equivalent(&old, &journal.restore().unwrap());

    journal
        .connection()
        .execute_batch("DROP TRIGGER fail_incremental_head")
        .unwrap();
    journal.commit_incremental(&tail, &bases).unwrap();
    assert_eq!(generation(&journal), initial_generation + 1);
    drop(journal);

    let (journal, restored) = EntityJournal::open(&path).unwrap();
    equivalent(&complete, &restored);
    let current = journal.history().latest(&scope).unwrap();
    assert_eq!(journal.history().version(&first, original), Ok(1));
    assert_eq!(
        journal.history().version(&current, original),
        Err(HistoryError::SourceDeleted)
    );
    let page = journal
        .history()
        .read(
            &current,
            appended,
            BodyField::Content,
            None,
            PageBudget {
                items: 2,
                bytes: 4096,
            },
        )
        .unwrap();
    assert_eq!(page.bytes, b"new tail");
}

#[test]
fn checkpoint_retains_cold_sessions_until_explicitly_excluded() {
    use std::collections::{BTreeMap, BTreeSet};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cold.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let mut active = state("active session");
    let mut complete = active.clone();
    complete
        .sessions
        .insert(8, archived_session(8, "cold source"));
    complete
        .sessions
        .insert(9, archived_session(9, "other cold source"));
    journal.commit(&complete).unwrap();
    let bases = BTreeMap::from([(7, 1)]);
    active.sessions.get_mut(&7).unwrap().messages.clear();
    active.sequence += 1;
    complete.sequence = active.sequence;
    let mut retained = BTreeSet::from([8, 9]);
    let scope = HistoryScope {
        project: "isolated".into(),
        session: 8,
    };
    let history_head = journal.history().latest(&scope).unwrap();

    journal
        .commit_incremental_retaining(&active, &bases, &retained)
        .unwrap();
    equivalent(&complete, &journal.restore().unwrap());
    assert_eq!(cold_changes(&journal), 0);

    assert!(retained.remove(&8));
    complete.sessions.remove(&8);
    journal
        .commit_incremental_retaining(&active, &bases, &retained)
        .unwrap();
    assert!(cold_changes(&journal) > 0);
    drop(journal);

    let (journal, restored) = EntityJournal::open_for_startup(&path).unwrap();
    equivalent(&complete, &restored);
    assert_eq!(journal.history().latest(&scope).unwrap(), history_head);
}

#[test]
fn backfill_commit_preserves_unloaded_sessions() {
    use std::collections::BTreeSet;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("backfill.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let mut active = state("legacy active body");
    active.sessions.get_mut(&7).unwrap().recovery = Default::default();
    let mut complete = active.clone();
    complete
        .sessions
        .insert(8, archived_session(8, "cold source"));
    journal.commit(&complete).unwrap();

    active.sequence += 1;
    active.sessions.get_mut(&7).unwrap().recovery.project.id =
        "isolated".into();
    crate::journal::register_appended_sources(&mut active).unwrap();
    journal
        .commit_retaining(&active, None, &BTreeSet::from([8]))
        .unwrap();

    complete.sequence = active.sequence;
    complete
        .sessions
        .insert(7, active.sessions.remove(&7).unwrap());
    equivalent(&complete, &journal.restore().unwrap());
    assert_eq!(cold_changes(&journal), 0);
    let scope = HistoryScope {
        project: "isolated".into(),
        session: 7,
    };
    let history = journal.history();
    let view = history.latest(&scope).unwrap();
    let message = complete.sessions[&7].recovery.sources[0].reference.message;
    let page = history
        .read(
            &view,
            message,
            BodyField::Content,
            None,
            PageBudget {
                items: 1,
                bytes: 4096,
            },
        )
        .unwrap();
    assert_eq!(page.bytes, b"legacy active body");
}

fn cold_changes(journal: &EntityJournal) -> usize {
    journal
        .connection()
        .query_row(
            "SELECT count(*) FROM entity_versions
         WHERE generation=?1 AND (owner='8' OR
           (namespace='sessions' AND owner='' AND k='8'))",
            [generation(journal)],
            |row| row.get(0),
        )
        .unwrap()
}

fn install_rollback_probe(journal: &EntityJournal) {
    journal.connection().execute_batch(
        "CREATE TEMP TRIGGER reject_prefix_delete BEFORE DELETE ON main.entities
         WHEN old.namespace='session.messages' AND old.owner='7'
              AND old.k='00000000000000000000'
         BEGIN SELECT RAISE(ABORT,'retained message entity was rewritten'); END;
         CREATE TEMP TRIGGER fail_incremental_head
         BEFORE UPDATE ON main.entity_head
         WHEN (SELECT count(*) FROM main.messages)=2
          AND (SELECT count(*) FROM main.tombstones)=1
         BEGIN SELECT RAISE(ABORT,'injected incremental rollback'); END;",
    ).unwrap();
}

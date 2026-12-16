//! 活动目录属性回归；由主线程统一执行 Rust 测试。
use super::*;
use crate::journal::entities::{EntityJournal, store::Writer};
use magumu_session_api::{Interaction, InteractionKind, Mail};
use proptest::prelude::*;

#[path = "fixtures.rs"]
#[allow(clippy::duplicate_mod)]
mod fixtures;
#[path = "active_pins.rs"]
mod pins;

fn budget() -> PageBudget {
    PageBudget {
        items: 1000,
        bytes: 128 * 1024,
    }
}

fn entries(journal: &EntityJournal, kind: Kind) -> Vec<ActiveEntity> {
    directory(journal.connection(), kind, None, budget())
        .unwrap()
        .items
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn finished_runs_stay_cold_and_updates_roll_back(
        completed in 20usize..100, active in 1usize..10,
        repeats in 1000usize..3000,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("active.sqlite");
        let (mut journal, _) = EntityJournal::open(&path).unwrap();
        let mut snapshot = fixtures::fixture("正文", 1);
        let template = snapshot.runs[&11].clone();
        snapshot.runs.clear();
        for ordinal in 0..completed + active {
            let id = ordinal as u64 + 100;
            let mut run = template.clone();
            run.id = id;
            run.text = "正文".repeat(repeats);
            run.state = if ordinal < completed { RunState::Completed }
                else { RunState::Generating };
            snapshot.runs.insert(id, run);
        }
        journal.append(&snapshot).unwrap();
        let old_view = journal.entity_view().unwrap();
        let first = entries(&journal, Kind::Run);
        prop_assert_eq!(first.len(), active);
        prop_assert!(first.iter().all(|entry| {
            entry.state.as_deref() == Some("Generating")
        }), "活动Run状态应保持Generating");
        // 目录在正文表禁止读取时仍可查询。
        journal.connection().execute_batch(
            "ALTER TABLE entity_chunks RENAME TO hidden_chunks;"
        ).unwrap();
        prop_assert_eq!(entries(&journal, Kind::Run).len(), active);
        journal.connection().execute_batch(
            "ALTER TABLE hidden_chunks RENAME TO entity_chunks;"
        ).unwrap();
        let removed = first[0].key.owner.parse::<u64>().unwrap();
        let before = journal.restore().unwrap();
        snapshot.runs.remove(&removed);
        snapshot.sequence += 1;
        {
            let transaction = journal.connection_mut().transaction().unwrap();
            EntityJournal::append_in(&transaction, &snapshot).unwrap();
            prop_assert_eq!(directory(&transaction, Kind::Run, None,
                budget()).unwrap().items.len(), active - 1);
            // drop 模拟提交前失败，索引、正文和根一起回滚。
        }
        prop_assert_eq!(entries(&journal, Kind::Run).len(), active);
        fixtures::equivalent(&before, &journal.restore().unwrap());
        journal.append(&snapshot).unwrap();
        prop_assert_eq!(entries(&journal, Kind::Run).len(), active - 1);
        let key = EntityKey {
            namespace: "run".into(), owner: removed.to_string(),
            key: "state".into(),
        };
        let body = journal.entity_read(&old_view, &key, None,
            budget()).unwrap();
        prop_assert_eq!(body.bytes, b"\"Generating\"");
    }

    #[test]
    fn delivery_answers_and_expiry_leave_the_directory(
        text in "[a-z中🙂]{1,60}", expired in any::<bool>(),
    ) {
        let temp = tempfile::tempdir().unwrap();
        let (mut journal, _) = EntityJournal::open(
            &temp.path().join("pending.sqlite")).unwrap();
        let mut snapshot = fixtures::fixture(&text, 1);
        snapshot.mail.push(Mail {
            delivery: MailDelivery::Pending, id: 33, from: 1, to: 2,
            task: None, reply_to: None, text: text.clone(),
        });
        snapshot.interactions.insert(44, Interaction {
            id: 44, agent: 1, task: 3, run: 11, lease: 0,
            kind: InteractionKind::Question {
                question: text.clone(), options: vec![],
            }, answer: None, expired: false,
        });
        journal.append(&snapshot).unwrap();
        prop_assert_eq!(entries(&journal, Kind::Mail).len(), 1);
        prop_assert_eq!(entries(&journal, Kind::Interaction).len(), 1);
        snapshot.mail[0].delivery = MailDelivery::Queued { execution: 3 };
        journal.append(&snapshot).unwrap();
        let queued = entries(&journal, Kind::Mail);
        prop_assert_eq!(queued[0].state.as_deref(),
            Some("queued"));
        snapshot.mail[0].delivery = MailDelivery::Delivered {
            run: 11, request_index: Some(0),
        };
        let interaction = snapshot.interactions.get_mut(&44).unwrap();
        interaction.expired = expired;
        interaction.answer = (!expired).then_some(text);
        journal.append(&snapshot).unwrap();
        prop_assert!(entries(&journal, Kind::Mail).is_empty());
        prop_assert!(entries(&journal, Kind::Interaction).is_empty());
    }

    #[test]
    fn composite_keyset_and_encoded_byte_budget(items in 1usize..8) {
        let temp = tempfile::tempdir().unwrap();
        let (mut journal, _) = EntityJournal::open(
            &temp.path().join("keys.sqlite")).unwrap();
        let transaction = journal.connection_mut().transaction().unwrap();
        let mut writer = Writer::new(&transaction).unwrap();
        let mut expected = Vec::new();
        for namespace in ["a", "b"] {
            for owner in ["", "中"] {
                for key in ["1", "11", "2"] {
                    writer.put(namespace, owner, key, &true).unwrap();
                    put(&transaction, Kind::Pin, namespace, owner, key,
                        Some("pinned")).unwrap();
                    expected.push((namespace.to_string(), owner.to_string(),
                        key.to_string()));
                }
            }
        }
        writer.finish(1, 1).unwrap();
        let mut after = None;
        let mut found = Vec::new();
        loop {
            let page = directory(&transaction, Kind::Pin, after.as_ref(),
                PageBudget { items, bytes: 200 }).unwrap();
            if page.items.is_empty() { break; }
            prop_assert!(page.items.len() <= items);
            prop_assert_eq!(page.items.iter().map(|entry| {
                serde_json::to_vec(entry).unwrap().len()
            }).sum::<usize>(), page.bytes);
            prop_assert!(page.bytes <= 200);
            for entry in &page.items {
                found.push((entry.key.namespace.clone(),
                    entry.key.owner.clone(), entry.key.key.clone()));
            }
            after = Some(page.items.last().unwrap().key.clone());
            if !page.more { break; }
        }
        prop_assert_eq!(found, expected);
        prop_assert!(directory(&transaction, Kind::Pin, None,
            PageBudget { items: 1, bytes: 1 }).is_err(),
            "单项超过预算应明确拒绝");
        transaction.execute(
            "DELETE FROM entities WHERE namespace='a'", []).unwrap();
        prop_assert_eq!(directory(&transaction, Kind::Pin, None,
            budget()).unwrap().items.len(), 6);
    }
}

#[test]
fn current_schema_requires_both_derived_indexes() {
    for ddl in [
        "DROP TABLE entity_active",
        "DROP INDEX entity_active_address",
        "DROP TABLE entity_message_runs",
        "DROP INDEX entity_message_runs_lookup",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("schema.sqlite");
        let (journal, _) = EntityJournal::open(&path).unwrap();
        journal.connection().execute_batch(ddl).unwrap();
        drop(journal);
        assert!(EntityJournal::open(&path).is_err());
        let connection = Connection::open(&path).unwrap();
        let version: u64 = connection
            .query_row("SELECT version FROM entity_schema", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 4);
    }
}

#[test]
fn activity_cursors_bind_database_kind_key_and_current_root() {
    let temp = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temp.path().join("first.sqlite")).unwrap();
    let mut snapshot = fixtures::fixture("小正文", 1);
    for (id, run) in &mut snapshot.runs {
        run.id = *id;
        run.state = RunState::Generating;
    }
    journal.append(&snapshot).unwrap();
    let view = journal.entity_view().unwrap();
    let limit = PageBudget {
        items: 1,
        bytes: 1024,
    };
    let first = journal.active(&view, Kind::Run, None, limit).unwrap();
    let cursor = first.next.unwrap();
    let (mut other, _) =
        EntityJournal::open(&temp.path().join("second.sqlite")).unwrap();
    other.append(&snapshot).unwrap();
    let other_view = other.entity_view().unwrap();
    let mut foreign = cursor.clone();
    foreign.view = other_view.clone();
    assert_eq!(
        other.active(&other_view, Kind::Run, Some(&foreign), limit),
        Err(HistoryError::InvalidCursor)
    );
    let mut changed = cursor.clone();
    changed.kind = Kind::Task;
    assert_eq!(
        journal.active(&view, Kind::Task, Some(&changed), limit),
        Err(HistoryError::InvalidCursor)
    );
    changed = cursor.clone();
    changed.after.owner = "9".repeat(21);
    assert_eq!(
        journal.active(&view, Kind::Run, Some(&changed), limit),
        Err(HistoryError::InvalidCursor)
    );
    snapshot.runs.get_mut(&11).unwrap().state = RunState::Completed;
    journal.append(&snapshot).unwrap();
    assert_eq!(
        journal.active(&view, Kind::Run, Some(&cursor), limit),
        Err(HistoryError::Conflict)
    );
    let current = journal.entity_view().unwrap();
    let last = journal.active(&current, Kind::Run, None, limit).unwrap();
    assert_eq!(last.items.len(), 1);
    assert!(last.next.is_none());
    assert_eq!(
        last.bytes,
        serde_json::to_vec(&last.items[0]).unwrap().len()
    );
}

#[test]
fn corrupted_large_active_fields_are_rejected_before_loading() {
    let temp = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temp.path().join("corrupt.sqlite")).unwrap();
    for column in ["namespace", "owner", "k", "state"] {
        let transaction = journal.connection_mut().transaction().unwrap();
        transaction
            .execute_batch("PRAGMA ignore_check_constraints=ON;")
            .unwrap();
        let mut writer = Writer::new(&transaction).unwrap();
        let large = "x".repeat(64 * 1024);
        let namespace = if column == "namespace" {
            &large
        } else {
            "runs"
        };
        let owner = if column == "owner" { &large } else { "" };
        let key = if column == "k" { &large } else { "11" };
        let state = if column == "state" { &large } else { "pinned" };
        writer.put(namespace, owner, key, &true).unwrap();
        put(&transaction, Kind::Pin, namespace, owner, key, Some(state))
            .unwrap();
        assert!(matches!(
            directory(&transaction, Kind::Pin, None, budget()),
            Err(HistoryError::StorageCorrupt)
        ));
        transaction.rollback().unwrap();
        journal
            .connection()
            .execute_batch("PRAGMA ignore_check_constraints=OFF;")
            .unwrap();
    }
}

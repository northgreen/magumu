use super::*;
use crate::{Agent, ExecutionSubject, Message, Run, Session};
use proptest::prelude::*;

#[path = "btw_tests/records.rs"]
mod records;

fn fixture(secret: &str) -> Snapshot {
    let mut snapshot = Snapshot::default();
    for id in 1..=3 {
        let agent = Agent {
            backend: None,
            id,
            name: format!("agent {id}"),
            role: "implementer".into(),
            model: "demo".into(),
            workspace: "/tmp".into(),
            session: id,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        };
        snapshot.sessions.insert(
            id,
            Session {
                id,
                messages: vec![Message::text(
                    "user",
                    match id {
                        1 => "PARENT_MESSAGE",
                        2 => "ORDINARY_CHILD_MESSAGE",
                        _ => secret,
                    },
                )],
                summaries: vec![],
                recovery: Default::default(),
                context_tokens: 0,
                context_revision: 0,
            },
        );
        if id > 1 {
            snapshot.subagents.insert(
                id,
                crate::subagent::Domain {
                    read_only: id == 3,
                    parent_sources: vec![],
                    max_steps: None,
                    parent_run: Some(1),
                    owner_agent: Some(1),
                    owner_session: Some(1),
                    run: id,
                    task: id,
                    agent,
                    depth: 1,
                    drained: false,
                },
            );
        } else {
            snapshot.agents.insert(id, agent);
        }
        snapshot.run_sessions.insert(id, id);
        snapshot.runs.insert(
            id,
            Run {
                id,
                agent: id,
                task: id,
                subject: ExecutionSubject::Subagent(id),
                lease: 1,
                state: RunState::Completed,
                prompt: if id == 3 { secret } else { "original prompt" }.into(),
                tools: vec![],
                text: if id == 3 { secret } else { "original answer" }.into(),
                error: None,
                steps: 0,
                input_tokens: 0,
                output_tokens: 0,
                requests: vec![],
            },
        );
    }
    let mut history = snapshot.runs[&3].clone();
    history.id = 4;
    snapshot.runs.insert(4, history);
    snapshot.run_sessions.insert(4, 3);
    snapshot
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3))]
    #[test]
    fn btw_projection_covers_append_compaction_and_legacy_replay(
        secret in "BTW_SECRET_[a-z]{16,32}",
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        let mut snapshot = fixture(&secret);
        records::add(&mut snapshot, &secret);
        let original = serde_json::to_value(&snapshot).unwrap();
        let expected = records::expected(&snapshot);
        let (mut journal, _) = Journal::open(&path).unwrap();
        journal.checkpoint(&snapshot).unwrap();
        let mut compacted = false;
        for state in [RunState::Generating, RunState::Completed] {
            snapshot.runs.get_mut(&3).unwrap().state = state;
            for _ in 0..4 {
                journal.append_with_limit(&snapshot, 1).unwrap();
                compacted |= journal.appended_records == 0;
                let disk = std::fs::read_to_string(&path).unwrap();
                prop_assert!(!disk.contains(&secret));
                for line in disk.lines() {
                    let saved: Snapshot = serde_json::from_str(line).unwrap();
                    prop_assert!(!saved.sessions.contains_key(&3));
                    prop_assert!(!saved.runs.contains_key(&4));
                    records::assert_records(&saved, &expected);
                }
            }
        }
        prop_assert!(compacted);
        prop_assert_eq!(serde_json::to_value(&snapshot).unwrap(), original);
        drop(journal);
        let (journal, replay) = Journal::open(&path).unwrap();
        let mut recovered = expected.clone();
        recovered.subagents.get_mut(&2).unwrap().drained = true;
        records::assert_records(&replay, &recovered);
        prop_assert!(!std::fs::read_to_string(&path).unwrap()
            .contains(&secret));
        drop(journal);
        // 模拟旧存档，恢复入口先清除 BTW，再处理普通中断执行。
        let mut legacy = serde_json::to_vec(&snapshot).unwrap();
        legacy.push(b'\n');
        std::fs::write(&path, legacy).unwrap();
        let (_journal, replay) = Journal::open(&path).unwrap();
        prop_assert!(!replay.subagents.contains_key(&3));
        prop_assert!(!replay.sessions.contains_key(&3));
        prop_assert!(!replay.runs.contains_key(&4));
        prop_assert!(replay.subagents.contains_key(&2));
        records::assert_records(&replay, &recovered);
        let disk = std::fs::read_to_string(&path).unwrap();
        let latest = disk.lines().last().unwrap();
        prop_assert!(!latest.contains(&secret));
        let saved: Snapshot = serde_json::from_str(latest).unwrap();
        records::assert_records(&saved, &recovered);
    }
}

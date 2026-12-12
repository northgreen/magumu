use super::*;
use crate::{Agent, ExecutionSubject, Message, Run, RunState, Session};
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

#[test]
fn migration_cleans_transient_bytes_before_publishing_database() {
    for transient_last in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("legacy.jsonl");
        let secret = "BTW_SECRET_PHYSICAL_MIGRATION_20261212";
        let transient = fixture(secret);
        let clean = crate::btw_persistence::persistent(&transient);
        let mut source = serde_json::to_vec(&transient).unwrap();
        source.push(b'\n');
        if !transient_last {
            serde_json::to_writer(&mut source, &clean).unwrap();
            source.push(b'\n');
        }
        std::fs::write(&path, &source).unwrap();
        // 直接验证发布切点，尚未执行Journal::open之后的恢复清理。
        let _lock = backend::acquire_lock(&path).unwrap();
        let database = backend::database_path(&path).unwrap();
        migration::create(&path, &database).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), source);
        for suffix in ["", "-wal", "-shm"] {
            let mut file = database.as_os_str().to_os_string();
            file.push(suffix);
            match std::fs::read(std::path::PathBuf::from(file)) {
                Ok(bytes) => assert!(
                    !bytes
                        .windows(secret.len())
                        .any(|part| part == secret.as_bytes())
                ),
                Err(error) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::NotFound,)
                }
            }
        }
        let persisted = Journal::read_latest(&path).unwrap();
        assert!(!persisted.sessions.contains_key(&3));
        assert!(!persisted.runs.contains_key(&4));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3))]
    #[test]
    fn btw_projection_covers_durable_commits_and_legacy_replay(
        secret in "BTW_SECRET_[a-z]{16,32}",
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        let mut snapshot = fixture(&secret);
        records::add(&mut snapshot, &secret);
        let original = serde_json::to_value(&snapshot).unwrap();
        let expected = records::expected(&snapshot);
        let (mut journal, _) = Journal::open(&path).unwrap();
        journal.append(&snapshot).unwrap();
        let generation = Journal::durable_generation(&path).unwrap();
        for state in [RunState::Generating, RunState::Completed] {
            snapshot.runs.get_mut(&3).unwrap().state = state;
            for _ in 0..4 {
                journal.append(&snapshot).unwrap();
                let next = Journal::durable_generation(&path).unwrap();
                // 只有进程态变化，持久实体相同，重复提交保持原代次。
                prop_assert_eq!(next, generation);
                let saved = Journal::read_latest(&path).unwrap();
                let disk = serde_json::to_value(&saved).unwrap().to_string();
                prop_assert!(!disk.contains(&secret));
                prop_assert!(!saved.sessions.contains_key(&3));
                prop_assert!(!saved.runs.contains_key(&4));
                records::assert_records(&saved, &expected);
            }
        }
        prop_assert_eq!(serde_json::to_value(&snapshot).unwrap(), original);
        drop(journal);
        let (journal, replay) = Journal::open(&path).unwrap();
        let mut recovered = expected.clone();
        recovered.subagents.get_mut(&2).unwrap().drained = true;
        records::assert_records(&replay, &recovered);
        let saved = Journal::read_latest(&path).unwrap();
        prop_assert!(!serde_json::to_value(&saved).unwrap()
            .to_string().contains(&secret));
        drop(journal);
        // 旧存档使用全新目录，保留源文件并核验迁移后的持久头。
        let legacy_root = tempfile::tempdir().unwrap();
        let legacy_path = legacy_root.path().join("journal.jsonl");
        let mut legacy = serde_json::to_vec(&snapshot).unwrap();
        legacy.push(b'\n');
        std::fs::write(&legacy_path, &legacy).unwrap();
        let (mut journal, replay) = Journal::open(&legacy_path).unwrap();
        prop_assert!(!replay.subagents.contains_key(&3));
        prop_assert!(!replay.sessions.contains_key(&3));
        prop_assert!(!replay.runs.contains_key(&4));
        prop_assert!(replay.subagents.contains_key(&2));
        records::assert_records(&replay, &recovered);
        prop_assert_eq!(&std::fs::read(&legacy_path).unwrap(), &legacy);
        let saved = Journal::read_latest(&legacy_path).unwrap();
        let disk = serde_json::to_value(&saved).unwrap().to_string();
        prop_assert!(!disk.contains(&secret));
        records::assert_records(&saved, &recovered);
        for _ in 0..4 {
            journal.append(&replay).unwrap();
            let saved = Journal::read_latest(&legacy_path).unwrap();
            records::assert_records(&saved, &recovered);
            prop_assert!(!serde_json::to_value(&saved).unwrap()
                .to_string().contains(&secret));
            prop_assert_eq!(&std::fs::read(&legacy_path).unwrap(), &legacy);
        }
    }
}

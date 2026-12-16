//! 实时主体与跨连接来源目录回归。
use super::*;

fn task(id: Id, state: TaskState) -> Task {
    Task {
        budget: crate::TaskBudget::default().freeze(Some(32)).unwrap(),
        usage: crate::TaskUsage::default(),
        completion: None,
        acceptance: "scope".into(),
        parent: None,
        dependencies: vec![],
        execution: crate::Execution {
            blocks: vec![],
            id,
            title: "fixture".into(),
            assigned: Some(1),
            state,
            revision: 0,
            lease: 1,
            attempts: vec![],
            result: None,
            error: None,
            authority: None,
            ceiling: None,
            handoff_ceilings: Default::default(),
        },
    }
}

pub(super) fn fixture() -> (Agent, Session, Task, Snapshot) {
    let agent = Agent {
        backend: None,
        id: 1,
        name: "fixture".into(),
        role: "reviewer".into(),
        model: "demo".into(),
        workspace: Path::new("/tmp/authority-fixture").into(),
        session: 2,
        current: Some(3),
        queue: vec![5],
        revision: 0,
        enabled: true,
    };
    let mut session = Session {
        id: 2,
        messages: vec![Message::text("user", "private evidence")],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState {
            project: ProjectIdentity {
                id: "authority-session".into(),
            },
            ..Default::default()
        },
    };
    synchronize(&mut session).unwrap();
    let running = task(3, TaskState::Running);
    let snapshot = Snapshot {
        agents: BTreeMap::from([(1, agent.clone())]),
        sessions: BTreeMap::from([(2, session.clone())]),
        tasks: BTreeMap::from([
            (3, running.clone()),
            (5, task(5, TaskState::Queued)),
        ]),
        roles: AgentSettings::demo()
            .roles
            .into_iter()
            .map(|role| (role.name.clone(), role))
            .collect(),
        ..Default::default()
    };
    (agent, session, running, snapshot)
}

pub(super) fn project() -> knowledge::ProjectIdentity {
    knowledge::ProjectIdentity {
        repository: "authority-fixture".into(),
        scope: "repository".into(),
    }
}

#[test]
fn queued_task_cannot_replace_the_running_tasks_source_principal() {
    let runtime =
        KnowledgeRuntime::open(Path::new(":memory:"), project()).unwrap();
    let (agent, session, running, snapshot) = fixture();
    runtime.ingest(&snapshot).unwrap();
    let reference = runtime
        .source(&session.recovery.sources[0].reference)
        .unwrap();
    assert!(
        runtime
            .store
            .original(&principal(&agent, &running), &reference)
            .is_ok()
    );
    assert_eq!(
        runtime
            .store
            .original(&principal(&agent, &snapshot.tasks[&5]), &reference)
            .unwrap_err(),
        knowledge::Error::Denied
    );
}

#[test]
fn another_connection_publishes_shared_fact_without_reopening_the_reader() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("knowledge.sqlite3");
    let reader = KnowledgeRuntime::open(&path, project()).unwrap();
    let writer = KnowledgeRuntime::open(&path, project()).unwrap();
    let (agent, session, running, mut snapshot) = fixture();
    let source = writer
        .source(&session.recovery.sources[0].reference)
        .unwrap();
    writer
        .store
        .index_original(&knowledge::Original {
            source: source.clone(),
            payload: serde_json::to_string(&session.messages[0]).unwrap(),
            search_text: "peer evidence".into(),
            dependencies: vec![],
            owner: "other-worktree:agent".into(),
            task: None,
        })
        .unwrap();
    // 发布者通过自身确认边界取得元数据，不替reader注册来源。
    drop(writer);
    let writer = KnowledgeRuntime::open(&path, project()).unwrap();
    writer.maintenance_authority(true);
    let entry = writer
        .store
        .write(
            "maintenance",
            knowledge::Draft {
                kind: knowledge::EntryKind::Memory(
                    knowledge::Category::Architecture,
                ),
                content: "live shared fact".into(),
                sources: vec![source.clone()],
            },
        )
        .unwrap();
    let facts = format!("{}:facts", principal(&agent, &running));
    // A peer publication still needs locally verifiable source provenance.
    let sessions = std::mem::take(&mut snapshot.sessions);
    reader.ingest(&snapshot).unwrap();
    assert_eq!(
        reader.store.get(&facts, entry.id).unwrap_err(),
        knowledge::Error::Denied,
    );
    snapshot.sessions = sessions;
    reader.ingest(&snapshot).unwrap();
    assert_eq!(
        reader.store.get(&facts, entry.id).unwrap().content,
        "live shared fact"
    );
    assert_eq!(
        reader
            .store
            .original(&principal(&agent, &running), &source)
            .unwrap_err(),
        knowledge::Error::Denied
    );
}

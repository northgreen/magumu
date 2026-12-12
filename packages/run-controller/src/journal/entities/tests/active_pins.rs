//! 授权追源缺陷回归：活动根闭包及历史关系退出均核对完整地址。
use super::*;
use magumu_session_api::{
    Agent, AgentLifecycle, AgentLifecycleOperation, AgentLifecycleStage,
    ConversationTurn, Execution, ExecutionSubject, Role, Run, Task,
    TaskMetadata, TaskState,
    agent_creation::CreatedAgentGrant,
    collaboration::{Principal, TaskLink},
    subagent::Domain,
};

fn execution(id: u64, state: TaskState, run: u64) -> Execution {
    Execution {
        blocks: vec![],
        id,
        title: "授权链夹具".into(),
        assigned: Some(1),
        state,
        revision: 1,
        lease: 1,
        attempts: vec![run],
        result: None,
        error: None,
        authority: Some(vec!["fs.read".into()]),
        ceiling: None,
        handoff_ceilings: Default::default(),
    }
}

fn run(id: u64, task: u64, state: RunState) -> Run {
    Run {
        id,
        agent: 1,
        task,
        subject: ExecutionSubject::ConversationTurn(task),
        lease: 1,
        state,
        prompt: "追源".into(),
        tools: vec![],
        text: "正文留在实体页".into(),
        error: None,
        steps: 1,
        input_tokens: 0,
        output_tokens: 0,
        requests: vec![],
    }
}

fn add_turn(snapshot: &mut Snapshot, id: u64, run_id: u64) {
    snapshot.turns.insert(
        id,
        ConversationTurn {
            execution: execution(id, TaskState::Completed, run_id),
            session: 7,
        },
    );
    snapshot
        .runs
        .insert(run_id, run(run_id, id, RunState::Completed));
}

fn add_task(snapshot: &mut Snapshot, id: u64, state: TaskState) {
    let run_id = id * 10;
    let run_state = if state.terminal() {
        RunState::Completed
    } else {
        RunState::Generating
    };
    snapshot.tasks.insert(
        id,
        Task {
            budget: Default::default(),
            usage: Default::default(),
            completion: None,
            execution: execution(id, state, run_id),
            acceptance: "地址完整".into(),
            parent: None,
            dependencies: vec![],
        },
    );
    let mut record = run(run_id, id, run_state);
    record.subject = ExecutionSubject::Task(id);
    snapshot.runs.insert(run_id, record);
}

fn delegated(snapshot: &mut Snapshot, child: u64, source: u64) {
    snapshot.task_metadata.insert(
        child,
        TaskMetadata {
            delegated_from: Some(source),
            ..TaskMetadata::default()
        },
    );
}

fn collaboration(snapshot: &mut Snapshot, child: u64, source: u64) {
    snapshot.collaboration.tasks.push(TaskLink {
        reviewer: None,
        group: 8,
        task: child,
        source: 9,
        author: Principal::Agent {
            agent: 1,
            run: source,
        },
    });
}

fn keys(journal: &EntityJournal) -> Vec<EntityKey> {
    entries(journal, Kind::Pin)
        .into_iter()
        .map(|entry| entry.key)
        .collect()
}

fn expected(addresses: &[(&str, u64)]) -> Vec<EntityKey> {
    let mut keys: Vec<_> = addresses
        .iter()
        .map(|(namespace, id)| EntityKey {
            namespace: (*namespace).into(),
            owner: String::new(),
            key: id.to_string(),
        })
        .collect();
    keys.sort_by(|a, b| {
        (&a.namespace, &a.owner, &a.key).cmp(&(&b.namespace, &b.owner, &b.key))
    });
    keys
}

fn snapshot() -> Snapshot {
    let mut snapshot = Snapshot {
        next_id: 100_000,
        ..Snapshot::default()
    };
    add_turn(&mut snapshot, 100, 1000);
    add_task(&mut snapshot, 200, TaskState::Running);
    snapshot
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn active_child_pins_source_execution_and_run_then_releases(
        collab in any::<bool>(), cold in 1u64..30,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let (mut journal, _) = EntityJournal::open(
            &temp.path().join("source.sqlite")).unwrap();
        let mut snapshot = snapshot();
        if collab { collaboration(&mut snapshot, 200, 1000); }
        else { delegated(&mut snapshot, 200, 1000); }
        // 累计完成任务带有相同来源；只有活动子项能打开追源闭包。
        for id in 500..500 + cold {
            add_task(&mut snapshot, id, TaskState::Completed);
            snapshot.tasks.get_mut(&id).unwrap().parent = Some(100);
            delegated(&mut snapshot, id, 1000);
            collaboration(&mut snapshot, id, 1000);
            let domain = domain(id + 10_000, id, Some(1000), true);
            snapshot.subagents.insert(domain.run, domain);
            snapshot.retired_agents.insert(id, agent(id, false));
            snapshot.created_agents.insert(id, grant(1, 100));
            snapshot.tasks.get_mut(&id).unwrap().handoff_ceilings
                .insert(1000, role());
        }
        // 旧租约尝试无需随当前授权读集驻留。
        let mut old_run = run(999, 100, RunState::Completed);
        old_run.lease = 0;
        snapshot.runs.insert(999, old_run);
        snapshot.turns.get_mut(&100).unwrap().execution.attempts.insert(0, 999);
        journal.append(&snapshot).unwrap();
        prop_assert_eq!(keys(&journal), expected(&[
            ("turns", 100), ("runs", 1000),
        ]));
        snapshot.tasks.get_mut(&200).unwrap().state = TaskState::Completed;
        snapshot.runs.get_mut(&2000).unwrap().state = RunState::Completed;
        journal.append(&snapshot).unwrap();
        prop_assert_eq!(keys(&journal), Vec::<EntityKey>::new());
        // 退出热集后，全部授权事实和原始实体仍可从磁盘恢复。
        let restored = journal.restore().unwrap();
        prop_assert!(restored.turns.contains_key(&100));
        prop_assert!(restored.runs.contains_key(&1000));
        prop_assert_eq!(restored.created_agents.len(), cold as usize);
    }
}

#[test]
fn multilevel_parent_delegation_collaboration_and_handoff_close_cycles() {
    let temp = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temp.path().join("cycle.sqlite")).unwrap();
    let mut snapshot = snapshot();
    snapshot.tasks.get_mut(&200).unwrap().state = TaskState::Completed;
    snapshot.runs.get_mut(&2000).unwrap().state = RunState::Completed;
    snapshot.tasks.get_mut(&200).unwrap().parent = Some(100);
    add_turn(&mut snapshot, 300, 3000);
    add_task(&mut snapshot, 400, TaskState::Running);
    snapshot.tasks.get_mut(&400).unwrap().parent = Some(200);
    delegated(&mut snapshot, 400, 3000);
    collaboration(&mut snapshot, 200, 3000);
    delegated(&mut snapshot, 300, 2000);
    delegated(&mut snapshot, 100, 3000);
    snapshot
        .tasks
        .get_mut(&400)
        .unwrap()
        .handoff_ceilings
        .insert(1000, role());
    // 最底层刻意收紧权限；缺失这一层的目录回归必须失败。
    snapshot.turns.get_mut(&100).unwrap().execution.authority = Some(vec![]);
    journal.append(&snapshot).unwrap();
    assert_eq!(
        keys(&journal),
        expected(&[
            ("tasks", 200),
            ("turns", 100),
            ("turns", 300),
            ("runs", 1000),
            ("runs", 2000),
            ("runs", 3000),
        ])
    );
    let reader = crate::journal::entities::store::Reader(journal.connection());
    let source: ConversationTurn = reader.value("turns", "", "100").unwrap();
    assert_eq!(source.execution.authority, Some(vec![]));
    let source_execution: u64 = reader.value("run", "1000", "task").unwrap();
    assert_eq!(source_execution, source.execution.id);
    snapshot.tasks.get_mut(&400).unwrap().state = TaskState::Completed;
    snapshot.runs.get_mut(&4000).unwrap().state = RunState::Completed;
    journal.append(&snapshot).unwrap();
    assert_eq!(keys(&journal), Vec::<EntityKey>::new());
}

fn role() -> Role {
    Role {
        name: "pin-test".into(),
        system_prompt: "测试授权上限".into(),
        system_prompt_file: None,
        tools: vec![],
        disabled_tools: vec![],
        disabled_capabilities: vec![],
        capabilities: vec![],
        permissions: vec![],
        write: false,
        execute: false,
        manage: false,
        confirm_write: true,
    }
}

fn agent(id: u64, enabled: bool) -> Agent {
    Agent {
        backend: None,
        id,
        name: "pin主体".into(),
        role: "pin-test".into(),
        model: "local".into(),
        workspace: "/tmp/pin-test".into(),
        session: 7,
        current: None,
        queue: vec![],
        revision: 1,
        enabled,
    }
}

fn grant(creator: u64, source_execution: u64) -> CreatedAgentGrant {
    CreatedAgentGrant {
        creator,
        source_execution,
        ceiling: role(),
    }
}

fn domain(
    id: u64,
    task: u64,
    parent_run: Option<u64>,
    drained: bool,
) -> Domain {
    Domain {
        read_only: false,
        parent_sources: vec![],
        max_steps: None,
        parent_run,
        owner_agent: None,
        owner_session: None,
        run: id,
        task,
        agent: agent(id, false),
        depth: 1,
        drained,
    }
}

#[test]
fn enabled_current_and_lifecycle_keep_only_reachable_creation_grants() {
    let temp = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temp.path().join("grant.sqlite")).unwrap();
    let mut snapshot = Snapshot::default();
    add_turn(&mut snapshot, 100, 1000);
    add_turn(&mut snapshot, 200, 2000);
    snapshot.agents.insert(7, agent(7, true));
    snapshot.retired_agents.insert(3, agent(3, false));
    snapshot.created_agents.insert(7, grant(3, 200));
    snapshot.created_agents.insert(3, grant(1, 100));
    let retained = expected(&[
        ("created_agents", 7),
        ("created_agents", 3),
        ("turns", 100),
        ("turns", 200),
        ("runs", 1000),
        ("runs", 2000),
    ]);
    journal.append(&snapshot).unwrap();
    assert_eq!(keys(&journal), retained);
    snapshot.agents.get_mut(&7).unwrap().enabled = false;
    journal.append(&snapshot).unwrap();
    assert_eq!(keys(&journal), Vec::<EntityKey>::new());
    snapshot.agents.get_mut(&7).unwrap().current = Some(200);
    journal.append(&snapshot).unwrap();
    assert_eq!(keys(&journal), retained);
    snapshot.agents.get_mut(&7).unwrap().current = None;
    snapshot.agent_lifecycle.insert(
        7,
        AgentLifecycle {
            operation: AgentLifecycleOperation::Stop,
            stage: AgentLifecycleStage::Finalization,
            error: None,
        },
    );
    journal.append(&snapshot).unwrap();
    assert_eq!(keys(&journal), retained);
    snapshot.agent_lifecycle.clear();
    let retired = snapshot.agents.remove(&7).unwrap();
    snapshot.retired_agents.insert(7, retired);
    journal.append(&snapshot).unwrap();
    assert_eq!(keys(&journal), Vec::<EntityKey>::new());
}

#[test]
fn undrained_internal_domain_keeps_parent_execution_until_drained() {
    let temp = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temp.path().join("drain.sqlite")).unwrap();
    let mut snapshot = Snapshot::default();
    add_turn(&mut snapshot, 100, 1000);
    snapshot
        .internal_executions
        .insert(300, execution(300, TaskState::Completed, 3000));
    let mut child = run(3000, 300, RunState::Completed);
    child.subject = ExecutionSubject::Subagent(300);
    snapshot.runs.insert(3000, child);
    snapshot
        .subagents
        .insert(3000, domain(3000, 300, Some(1000), false));
    journal.append(&snapshot).unwrap();
    assert_eq!(
        keys(&journal),
        expected(&[
            ("subagents", 3000),
            ("internal_executions", 300),
            ("runs", 3000),
            ("turns", 100),
            ("runs", 1000),
        ])
    );
    snapshot.subagents.get_mut(&3000).unwrap().drained = true;
    journal.append(&snapshot).unwrap();
    assert_eq!(keys(&journal), Vec::<EntityKey>::new());
}

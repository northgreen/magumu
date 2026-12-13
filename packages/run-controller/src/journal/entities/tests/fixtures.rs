//! 强类型夹具覆盖嵌套累计集合及进程态省略。
use crate::{Message, Run, RunState, Session, Snapshot};
use magumu_session_api::*;

pub(super) fn fixture(text: &str, sequence: u64) -> Snapshot {
    let mut snapshot = Snapshot {
        sequence,
        next_id: u64::MAX,
        notices: vec![text.into(), text.into(), "尾部".into()],
        supervisors: vec![1, 1, 2],
        default_model: Some("本地模型".into()),
        default_model_source: "runtime".into(),
        ..Snapshot::default()
    };
    let session = session(text);
    snapshot.sessions.insert(7, session.clone());
    snapshot.sessions.insert(8, session);
    snapshot.runs.insert(11, run(text));
    snapshot.runs.insert(12, run(text));
    snapshot.run_sessions.insert(11, 7);
    snapshot.run_sessions.insert(12, 8);
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: text.into(),
            role: "worker".into(),
            model: "local".into(),
            workspace: "/tmp/fixture".into(),
            session: 7,
            current: Some(3),
            queue: vec![3, 3, 4],
            revision: 9,
            enabled: true,
        },
    );
    snapshot
        .retired_agents
        .insert(99, snapshot.agents[&1].clone());
    snapshot.agent_lifecycle.insert(
        1,
        AgentLifecycle {
            operation: AgentLifecycleOperation::Stop,
            stage: AgentLifecycleStage::Execution,
            error: None,
        },
    );
    snapshot
        .tool_selections
        .insert("展示".into(), Default::default());
    snapshot.components.push(ComponentStatus {
        requires: vec![],
        optional: vec![],
        provides: vec![],
        id: "临时".into(),
        parent: None,
        retired: false,
        dependencies: vec![],
        pending_effects: 0,
        failed_effect: None,
        error: None,
        name: "组件".into(),
        state: "ready".into(),
        epoch: 1,
        blockers: vec![],
    });
    snapshot
}

fn session(text: &str) -> Session {
    let reference = SourceRef {
        project: ProjectIdentity {
            id: "fixture".into(),
        },
        session: 7,
        message: 1,
        part: SourcePart::Message,
        call: None,
        digest: 19,
    };
    let summary = Summary {
        start: 0,
        end: 2,
        source_digest: 19,
        text: text.into(),
        generator: "local".into(),
        active: true,
    };
    let compartment = Compartment {
        level: 1,
        sources: vec![reference.clone()],
        source_revision: 1,
        digest: 19,
        text: text.into(),
        generator: "local".into(),
        budget: 4096,
        generation: 3,
    };
    let recovery = RecoveryState {
        project: reference.project.clone(),
        next_message: 5,
        next_operation: 3,
        revision: 7,
        historian_generation: 3,
        materialization_epoch: 2,
        sources: vec![SourceEntry {
            reference: reference.clone(),
            ordinal: 0,
        }],
        operations: vec![ProjectionOperation {
            id: 1,
            source: reference,
            requested_revision: 7,
            status: ProjectionStatus::Pending,
        }],
        compartments: vec![compartment],
        deleted_sources: vec![2, 2, 3],
        restored: vec![4, 4],
        knowledge_publications: vec![text.into(), text.into()],
        materialized: Some(materialized(text)),
        ..RecoveryState::default()
    };
    Session {
        id: 70,
        context_tokens: 93,
        context_revision: 12,
        messages: vec![
            Message::text("user", text),
            Message::text("assistant", "回复"),
            Message::text("user", text),
        ],
        summaries: vec![summary.clone(), summary],
        recovery,
    }
}

fn run(text: &str) -> Run {
    let request = RequestRecord {
        thinking: None,
        parent_request: None,
        failure: None,
        selection: Default::default(),
        context_usage: None,
        usage: None,
        instructions: None,
        finish: None,
        model: "local".into(),
        system_prompt: text.into(),
        tools: vec![].into(),
        context_revision: 12,
        runtime_context: "环境".into(),
    };
    let mut second = request.clone();
    second.system_prompt = "另一次请求".into();
    Run {
        id: 110,
        agent: 1,
        task: 3,
        subject: ExecutionSubject::Task(3),
        lease: 7,
        state: RunState::Generating,
        prompt: text.into(),
        tools: vec![],
        text: text.into(),
        error: None,
        steps: 2,
        input_tokens: 100,
        output_tokens: 20,
        requests: vec![request.clone(), second, request],
    }
}

fn materialized(text: &str) -> ContextMaterialization {
    ContextMaterialization {
        format_version: 3,
        system: Message::text("system", text),
        epoch: 2,
        model: "local".into(),
        project: "fixture".into(),
        system_digest: 1,
        tools_digest: 2,
        selection_digest: 3,
        budget: 4096,
        source_count: 3,
        source_digest: 19,
        visibility_digest: 4,
        summaries_digest: 5,
        summaries_count: 2,
        compartments_count: 1,
        baseline_summaries_count: 2,
        baseline_compartments_count: 1,
        m0: text.into(),
        m1: "增量".into(),
        entries: vec![
            FrozenProjectionEntry {
                ordinal: 0,
                projected: Some(Message::text("user", text)),
            },
            FrozenProjectionEntry {
                ordinal: 1,
                projected: None,
            },
        ],
        runtime: vec![
            RuntimeProjectionEntry {
                position: 6,
                content: text.into(),
            },
            RuntimeProjectionEntry {
                position: 7,
                content: text.into(),
            },
        ],
        last_used_ms: 23,
        folded_tokens: 1024,
        reason: MaterializationReason::Initial,
    }
}

pub(super) fn equivalent(expected: &Snapshot, actual: &Snapshot) {
    assert_eq!(expected.sequence, actual.sequence);
    assert_eq!(expected.next_id, actual.next_id);
    // 仅测试逐字段等价；生产路径始终使用分实体流式编码。
    macro_rules! fields {
        ($($name:ident),*) => { $(
            assert_eq!(serde_json::to_string(&expected.$name).unwrap(),
                serde_json::to_string(&actual.$name).unwrap(),
                "{}",stringify!($name));
        )* };
    }
    fields!(
        agent_lifecycle,
        workspace_failures,
        workspace_recoveries,
        retired_agents,
        created_agents,
        dedicated_roles,
        collaboration,
        task_metadata,
        internal_executions,
        turns,
        thinking,
        agent_thinking,
        run_sessions,
        subagents,
        supervisors,
        interjections,
        capability_grants,
        resources,
        approval,
        agents,
        tasks,
        sessions,
        runs,
        interactions,
        mail,
        tools,
        roles,
        notices,
        catalog,
        lua_tools,
        default_model,
        default_model_source,
        model_selections,
        model_metadata
    );
    assert!(actual.scheduling.is_empty());
    assert!(actual.tool_selections.is_empty());
    assert!(actual.components.is_empty());
}

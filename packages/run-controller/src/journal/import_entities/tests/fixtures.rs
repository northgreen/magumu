//! 小型强类型夹具；整体 JSON 分配仅用于测试。
use crate::{Message, Run, RunState, Session, Snapshot};
use magumu_session_api::*;

pub(super) fn fixture(text: &str, sequence: u64) -> Snapshot {
    let mut snapshot = Snapshot {
        sequence,
        next_id: u64::MAX,
        notices: vec![text.into(), "尾部".into()],
        supervisors: vec![1, 2],
        default_model: Some("local".into()),
        default_model_source: "runtime".into(),
        ..Snapshot::default()
    };
    let session = Session {
        id: 70,
        messages: vec![
            Message::text("user", text),
            Message::text("assistant", "回复"),
        ],
        summaries: vec![Summary {
            start: 0,
            end: 1,
            source_digest: 5,
            text: text.into(),
            generator: "local".into(),
            active: true,
        }],
        context_tokens: 93,
        context_revision: 12,
        recovery: RecoveryState {
            deleted_sources: vec![2, 3],
            restored: vec![4],
            knowledge_publications: vec![text.into()],
            materialized: Some(materialized(text)),
            ..RecoveryState::default()
        },
    };
    snapshot.sessions.insert(7, session.clone());
    snapshot.sessions.insert(
        8,
        Session {
            recovery: RecoveryState::default(),
            ..session
        },
    );
    let run = Run {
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
        requests: vec![RequestRecord {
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
        }],
    };
    snapshot.runs.insert(11, run.clone());
    snapshot.runs.insert(12, run);
    snapshot.run_sessions.insert(11, 7);
    snapshot.run_sessions.insert(12, 8);
    snapshot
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
        entries: vec![FrozenProjectionEntry {
            ordinal: 0,
            projected: Some(Message::text("user", text)),
        }],
        runtime: vec![RuntimeProjectionEntry {
            position: 6,
            content: text.into(),
        }],
        last_used_ms: 23,
        folded_tokens: 1024,
        reason: MaterializationReason::Initial,
    }
}

pub(super) fn equivalent(expected: &Snapshot, actual: &Snapshot) {
    let mut expected = serde_json::to_value(expected).unwrap();
    let mut actual = serde_json::to_value(actual).unwrap();
    for field in ["components", "scheduling", "tool_selections"] {
        expected.as_object_mut().unwrap().remove(field);
        actual.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(expected, actual);
}

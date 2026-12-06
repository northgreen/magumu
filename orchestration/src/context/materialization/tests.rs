//! 物化必须稳定实际消息前缀，不能仅证明保存了相同缓存键。
use super::*;

mod tool_cache;

fn fixture() -> (ContextBuilder, Session) {
    let builder = ContextBuilder {
        limit: 100_000,
        output_reserve: 4096,
        margin: 1024,
    };
    let mut session = Session {
        id: 7,
        messages: vec![
            Message::text("user", "原始问题"),
            Message::text("assistant", "已经验证的证据"),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    };
    session.recovery.project = ProjectIdentity {
        id: "project".into(),
    };
    synchronize(&mut session).unwrap();
    (builder, session)
}
fn prepare(
    builder: &ContextBuilder,
    session: &Session,
    live: &str,
) -> MaterializedProjection {
    builder
        .materialize(session, "可信规则", live, &[], &crate::DemoModel, "test")
        .unwrap()
}
fn commit(
    session: &mut Session,
    candidate: MaterializedProjection,
) -> Vec<Message> {
    session.recovery.materialization_epoch = candidate.materialization.epoch;
    session.recovery.materialized = Some(candidate.materialization);
    candidate.messages
}
#[test]
fn changing_runtime_and_appending_history_preserves_previous_prefix() {
    let (builder, mut session) = fixture();
    let initial = prepare(&builder, &session, "Run 1");
    let first = commit(&mut session, initial);
    session.messages.push(Message::text("user", "本轮新增问题"));
    synchronize(&mut session).unwrap();
    let second = prepare(&builder, &session, "Run 2; new mail");
    assert_eq!(second.materialization.epoch, 1);
    assert_eq!(
        second.materialization.reason,
        MaterializationReason::PrefixReplay
    );
    assert_eq!(second.materialization.m1, HISTORY_SINCE_EMPTY);
    assert_eq!(
        serde_json::to_value(&first[..first.len() - 1]).unwrap(),
        serde_json::to_value(&second.messages[..first.len() - 1]).unwrap()
    );
    assert!(
        second
            .messages
            .last()
            .unwrap()
            .content
            .contains("Run 2; new mail")
    );
    assert!(!second.materialization.m0.contains("Run 1"));
    assert!(
        second
            .materialization
            .entries
            .iter()
            .all(|entry| entry.projected.is_none())
    );
}
#[test]
fn published_summary_refreshes_m1_once_and_old_summary_edits_fold() {
    let (builder, mut session) = fixture();
    let initial = prepare(&builder, &session, "Run 1");
    let baseline = initial.materialization.m0.clone();
    commit(&mut session, initial);
    session.summaries.push(Summary {
        start: 0,
        end: 1,
        source_digest: digest(&session.messages[..1]),
        text: "P1摘要保留准确证据".into(),
        generator: "test".into(),
        active: true,
    });
    let next = prepare(&builder, &session, "Run 2");
    assert_eq!(next.materialization.epoch, 1);
    assert_eq!(next.materialization.m0, baseline);
    assert!(next.materialization.m1.contains("P1摘要保留准确证据"));
    assert_eq!(
        next.materialization.reason,
        MaterializationReason::HistoryPublished
    );
    let delta = next.materialization.m1.clone();
    commit(&mut session, next);
    let next = prepare(&builder, &session, "Run 3");
    assert_eq!(next.materialization.m1, delta);
    assert_eq!(
        next.materialization.reason,
        MaterializationReason::PrefixReplay
    );
    session.summaries[0].text = "修正后的证据".into();
    let next = prepare(&builder, &session, "Run 4");
    assert_eq!(next.materialization.epoch, 2);
    assert_eq!(
        next.materialization.reason,
        MaterializationReason::HistoryReplaced
    );
    assert!(next.materialization.m0.contains("修正后的证据"));
    assert_eq!(next.materialization.m1, HISTORY_SINCE_EMPTY);
}
#[test]
fn deletion_invalidates_cached_content_immediately() {
    let (builder, mut session) = fixture();
    let next = prepare(&builder, &session, "Run 1");
    commit(&mut session, next);
    session
        .recovery
        .deleted_sources
        .push(session.recovery.sources[0].reference.message);
    let next = prepare(&builder, &session, "Run 2");
    assert_eq!(
        next.materialization.reason,
        MaterializationReason::VisibilityChanged
    );
    assert_eq!(next.materialization.epoch, 2);
    assert!(
        !next
            .messages
            .iter()
            .any(|message| message.content.contains("原始问题"))
    );
    assert_eq!(
        session.messages[0].content, "原始问题",
        "原文不能被回收删除"
    );
}
#[test]
fn model_rules_budget_idle_and_explicit_rebuild_do_not_reuse_old_epoch() {
    let (builder, mut session) = fixture();
    let next = prepare(&builder, &session, "Run 1");
    commit(&mut session, next);
    let rules = builder
        .materialize(
            &session,
            "新规则",
            "Run 2",
            &[],
            &crate::DemoModel,
            "test",
        )
        .unwrap();
    assert_eq!(
        rules.materialization.reason,
        MaterializationReason::SystemChanged
    );
    let model = builder
        .materialize(
            &session,
            "可信规则",
            "Run 2",
            &[],
            &crate::DemoModel,
            "other",
        )
        .unwrap();
    assert_eq!(
        model.materialization.reason,
        MaterializationReason::ModelChanged
    );
    let tools = vec![ToolSpec {
        default_policy: None,
        name: "test.read".into(),
        description: "read".into(),
        input: serde_json::json!({"type":"object"}),
        output: serde_json::json!({"type":"object"}),
        generation: 1,
        permission: crate::Permission::Read,
        parallel: true,
    }];
    let changed = builder
        .materialize(
            &session,
            "可信规则",
            "Run 2",
            &tools,
            &crate::DemoModel,
            "test",
        )
        .unwrap();
    assert_eq!(
        changed.materialization.reason,
        MaterializationReason::ToolsChanged
    );
    let smaller = ContextBuilder {
        limit: 50_000,
        ..builder.clone()
    };
    assert_eq!(
        prepare(&smaller, &session, "Run 2").materialization.reason,
        MaterializationReason::BudgetChanged
    );
    session.recovery.materialized.as_mut().unwrap().last_used_ms = 0;
    assert_eq!(
        prepare(&builder, &session, "Run 2").materialization.reason,
        MaterializationReason::IdleExpired
    );
    session.recovery.reset_projection();
    let next = prepare(&builder, &session, "Run 3");
    assert_eq!(next.materialization.epoch, 2);
}

#[test]
fn source_revision_preserves_prefix_when_tool_definitions_are_identical() {
    let (builder, mut session) = fixture();
    let next = prepare(&builder, &session, "Run 1");
    commit(&mut session, next);
    let stable = prepare(&builder, &session, "Run 2");
    assert_eq!(
        stable.materialization.reason,
        MaterializationReason::PrefixReplay
    );
    session.recovery.tool_selection.tools.push(
        crate::capability::ResolvedTool {
            name: "fs.read".into(),
            sources: vec![vec![crate::capability::Source {
                instance: 17,
                name: "mcp.server".into(),
                revision: 17,
            }]],
        },
    );
    let refreshed = prepare(&builder, &session, "Run 3");
    assert_eq!(
        refreshed.materialization.reason,
        MaterializationReason::PrefixReplay
    );
    assert_eq!(
        refreshed.materialization.epoch,
        stable.materialization.epoch
    );
    assert_ne!(
        refreshed.materialization.selection_digest,
        stable.materialization.selection_digest
    );
    assert_eq!(
        serde_json::to_value(
            &refreshed.messages[..refreshed.messages.len() - 1]
        )
        .unwrap(),
        serde_json::to_value(&stable.messages[..stable.messages.len() - 1])
            .unwrap()
    );
}

#[test]
fn renderer_upgrade_and_corrupted_cached_system_rebuild_from_trusted_rules() {
    let (builder, mut session) = fixture();
    let next = prepare(&builder, &session, "Run 1");
    commit(&mut session, next);
    session
        .recovery
        .materialized
        .as_mut()
        .unwrap()
        .format_version = 0;
    assert_eq!(
        prepare(&builder, &session, "Run 2").materialization.reason,
        MaterializationReason::RendererChanged
    );
    let cache = session.recovery.materialized.as_mut().unwrap();
    cache.format_version = FORMAT_VERSION;
    cache.system.content = "不应复用的缓存正文".into();
    let next = prepare(&builder, &session, "Run 3");
    assert_eq!(
        next.materialization.reason,
        MaterializationReason::InvalidMaterialization
    );
    assert!(!next.messages[0].content.contains("不应复用"));
    assert!(next.messages[0].content.contains("可信规则"));
}

#[test]
fn invalid_cached_coordinates_rebuild_without_indexing_outside_original_history()
 {
    let (builder, mut session) = fixture();
    let next = prepare(&builder, &session, "Run 1");
    commit(&mut session, next);
    session.recovery.materialized.as_mut().unwrap().entries[0].ordinal =
        usize::MAX;
    let next = prepare(&builder, &session, "Run 2");
    assert_eq!(
        next.materialization.reason,
        MaterializationReason::InvalidMaterialization
    );
    assert!(
        next.messages
            .iter()
            .any(|message| message.content == "原始问题")
    );
}

#[test]
fn exhausted_materialization_epoch_is_an_explicit_error_not_a_reused_identity()
{
    let (builder, mut session) = fixture();
    session.recovery.materialization_epoch = u64::MAX;
    assert!(matches!(
        builder.materialize(
            &session,
            "可信规则",
            "Run 1",
            &[],
            &crate::DemoModel,
            "test"
        ),
        Err(Error::Protocol(_))
    ));
    assert_eq!(session.messages[0].content, "原始问题");
}

#[test]
fn restoring_an_applied_source_invalidates_its_frozen_hidden_projection() {
    let (builder, mut session) = fixture();
    let source = session.recovery.sources[0].reference.clone();
    session
        .recovery
        .reduce(&session.messages, source.clone(), 0)
        .unwrap();
    session.recovery.rebuild(
        &session.messages,
        session.messages.len(),
        &ProjectionProtection::default(),
        true,
        "test-boundary",
    );
    let hidden = prepare(&builder, &session, "Run 1");
    assert!(
        !hidden
            .messages
            .iter()
            .any(|message| message.content.contains("原始问题"))
    );
    commit(&mut session, hidden);
    session
        .recovery
        .restore(&source, &session.messages)
        .unwrap();
    let next = prepare(&builder, &session, "Run 2");
    assert_eq!(
        next.materialization.reason,
        MaterializationReason::VisibilityChanged
    );
    assert!(
        next.messages
            .iter()
            .any(|message| message.content.contains("原始问题"))
    );
}

#[test]
fn large_new_tail_cannot_bypass_hard_budget_by_replaying_a_cached_prefix() {
    let (builder, mut session) = fixture();
    let next = prepare(&builder, &session, "Run 1");
    commit(&mut session, next);
    let budget = builder.budget().unwrap();
    // 按当前公式构造必然超出窗口的输入，避免依赖旧字节计数。
    let oversized = "x".repeat(budget.saturating_add(1) * 4);
    assert!(crate::DemoModel.tokens(&oversized) > budget);
    session.messages.push(Message::text("user", oversized));
    synchronize(&mut session).unwrap();
    assert!(matches!(
        builder.materialize(
            &session,
            "可信规则",
            "Run 2",
            &[],
            &crate::DemoModel,
            "test"
        ),
        Err(Error::ContextBudgetExceeded)
    ));
}
proptest::proptest! {
    #[test]
    fn persisted_cache_replays_without_duplicating_raw_history(
        repetitions in 6000usize..11000,
    ) {
        let (builder, mut session) = fixture();
        // 缓存包含固定系统规范；复制生成的原文仍会违反五分之一上限。
        session.messages.push(Message::text(
            "user",
            "正文".repeat(repetitions),
        ));
        synchronize(&mut session).unwrap();
        let next = prepare(&builder, &session, "Run 1");
        let bytes = serde_json::to_vec(&next.materialization).unwrap();
        assert!(next.materialization.entries.iter().all(|entry| {
            entry.projected.is_none()
        }));
        assert!(
            bytes.len() < session.messages[2].content.len() / 5,
            "cache={} raw={} m0={} m1={}",
            bytes.len(),
            session.messages[2].content.len(),
            next.materialization.m0.len(),
            next.materialization.m1.len(),
        );
        commit(&mut session, next);
        let restored: Session = serde_json::from_slice(
            &serde_json::to_vec(&session).unwrap(),
        ).unwrap();
        let replay = prepare(&builder, &restored, "Run 2");
        assert_eq!(
            replay.materialization.reason,
            MaterializationReason::PrefixReplay,
        );
        assert!(replay.messages.iter().any(|message| {
            message.content == session.messages[2].content
        }));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(8))]
    #[test]
    fn journal_restore_recounts_projection_and_preserves_request_facts(
        size in 20usize..1000, old_input in 10000usize..100000,
        old_format in 1u32..FORMAT_VERSION,
    ) {
        use crate::{ContextUsage, Journal, Run, RunState, Snapshot};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("recount.jsonl");
        let (builder, mut session) = fixture();
        session.messages.push(Message::text("user", "中文😀".repeat(size)));
        synchronize(&mut session).unwrap();
        let candidate = prepare(&builder, &session, "Run 1");
        commit(&mut session, candidate);
        let cache = session.recovery.materialized.as_mut().unwrap();
        cache.format_version = old_format;
        cache.folded_tokens = old_input;
        session.context_tokens = old_input;
        let raw = serde_json::to_value(&session.messages).unwrap();
        let request = crate::RequestRecord {
            thinking: None, parent_request: None, failure: None,
            selection: Default::default(),
            context_usage: Some(ContextUsage {
                input: old_input, capacity: builder.limit,
                output_reserve: builder.output_reserve,
                input_budget: builder.budget().unwrap(), estimated_parts: true,
                segments: vec![],
            }),
            usage: Some(crate::ModelUsage {
                input: old_input as u64, output: 7, cache_read: Some(8),
                cache_write: Some(9), reasoning: Some(2),
            }),
            instructions: None, finish: None, model: "test".into(),
            system_prompt: "可信规则".into(), tools: vec![].into(),
            context_revision: 0, runtime_context: "Run 1".into(),
        };
        let audit = serde_json::to_value(&request).unwrap();
        let mut snapshot = Snapshot::default();
        snapshot.sessions.insert(session.id, session);
        snapshot.runs.insert(1, Run {
            id: 1, agent: 1, task: 1, subject: crate::ExecutionSubject::Task(1),
            lease: 1, state: RunState::Completed, prompt: String::new(),
            tools: vec![], text: String::new(), error: None, steps: 1,
            input_tokens: old_input as u64, output_tokens: 7,
            requests: vec![request],
        });
        let (mut journal, _) = Journal::open(&path).unwrap();
        journal.append(&snapshot).unwrap();
        drop(journal);
        let (_journal, restored) = Journal::open(&path).unwrap();
        let restored_session = &restored.sessions[&7];
        let recounted = prepare(&builder, restored_session, "Run 2");
        proptest::prop_assert_eq!(recounted.materialization.reason,
            MaterializationReason::RendererChanged);
        proptest::prop_assert_eq!(
            recounted.materialization.format_version, FORMAT_VERSION);
        proptest::prop_assert_eq!(recounted.tokens,
            crate::DemoModel.input_tokens(&recounted.messages, &[]).unwrap());
        proptest::prop_assert_eq!(serde_json::to_value(
            &restored_session.messages).unwrap(), raw);
        proptest::prop_assert_eq!(serde_json::to_value(
            &restored.runs[&1].requests[0]).unwrap(), audit);
        // 新服务只持运行期校准状态，旧 Journal 的账单不能成为新样本。
        let service = crate::components::model::ModelService::new(
            std::rc::Rc::new(crate::DemoModel));
        let cold = service.tokens(crate::TokenInput::Request {
            messages: recounted.messages.clone(), tools: vec![],
        }).unwrap();
        proptest::prop_assert_eq!(cold as usize, recounted.tokens);
    }
}

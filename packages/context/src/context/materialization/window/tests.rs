//! 分页重放与完整会话对照，坐标规模不影响活动集合。
use super::*;
use crate::window::{SourceReadSet, SourceSegment, ValidSourceCover};
use crate::{ContextBuilderExt, RecoveryState};
use proptest::prelude::*;

fn fixture() -> (ContextBuilder, PromptInstructions, Session) {
    let mut session = Session {
        id: 7,
        messages: vec![
            Message::text("user", "问题"),
            Message::text("assistant", "旧证据"),
            Message::text("user", "尾问题"),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 3,
        recovery: RecoveryState::default(),
    };
    session.recovery.project.id = "project".into();
    session.messages[2].role = "assistant".into();
    session.messages[2].calls.push(crate::ToolCall {
        id: "interrupted-call".into(),
        name: "local.read".into(),
        arguments: serde_json::json!({"path": "fixture"}),
    });
    session.messages[2].replay = Some(magumu_session_api::ModelReplay {
        domain: "fixture".into(),
        items: vec![serde_json::json!({"type": "function_call"})],
        summary: vec![],
    });
    synchronize(&mut session).unwrap();
    session.summaries.push(Summary {
        start: 0,
        end: 2,
        source_digest: crate::digest(&session.messages[..2]),
        text: "历史摘要".into(),
        generator: "test".into(),
        active: true,
    });
    let builder = ContextBuilder {
        limit: 100_000,
        output_reserve: 4096,
        margin: 1024,
    };
    (
        builder,
        PromptInstructions::interactive("可信规则"),
        session,
    )
}

fn cover(
    session: &Session,
    cached: &ContextMaterialization,
) -> ValidSourceCover {
    ValidSourceCover {
        session: session.id,
        project: session.recovery.project.id.clone(),
        context_revision: session.context_revision,
        recovery_revision: session.recovery.revision,
        epoch: cached.epoch,
        end: cached.source_count,
        source_digest: cached.source_digest,
        visibility_digest: cached.visibility_digest,
        summaries_digest: cached.summaries_digest,
        view: None,
    }
}

fn tool() -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: "ctx_expand".into(),
        description: "expand".into(),
        input: serde_json::json!({}),
        output: serde_json::json!({}),
        generation: 1,
        permission: magumu_tools_provider::Permission::Read,
        parallel: true,
    }
}

#[tokio::test]
async fn sparse_summary_replay_matches_complete_session_with_source_tags() {
    let (builder, system, mut session) = fixture();
    let tools = [tool()];
    let model = crate::test_support::CountingModel;
    let first = builder
        .materialize_frozen(
            &session,
            &system.assemble(),
            &system.render_runtime("first"),
            &tools,
            &model,
            "test",
        )
        .unwrap();
    session.recovery.materialization_epoch = first.materialization.epoch;
    session.recovery.materialized = Some(first.materialization);
    session.messages.push(Message::text("user", "新增尾部"));
    synchronize(&mut session).unwrap();
    let cached = session.recovery.materialized.as_ref().unwrap();
    let covers = [cover(&session, cached)];
    let segments = [
        SourceSegment {
            start: 0,
            messages: &session.messages[..1],
            sources: &session.recovery.sources[..1],
        },
        SourceSegment {
            start: 2,
            messages: &session.messages[2..],
            sources: &session.recovery.sources[2..],
        },
    ];
    let input = PrepareWindowInput {
        window: SourceWindow {
            session: session.id,
            project: &session.recovery.project.id,
            context_revision: session.context_revision,
            recovery_revision: session.recovery.revision,
            epoch: cached.epoch,
            absolute_total: session.messages.len(),
            segments: &segments,
            summaries: &session.summaries,
            recovery: &session.recovery,
            materialization: Some(cached),
            valid_covers: &covers,
            read_set: SourceReadSet {
                view: None,
                entities: &[],
            },
        },
        builder: &builder,
        system: &system,
        live: "next",
        tools: &tools,
        model: "test",
    };
    let sparse = materialize(&input, &model).unwrap();
    let full = builder
        .materialize_frozen(
            &session,
            &system.assemble(),
            &system.render_runtime("next"),
            &tools,
            &model,
            "test",
        )
        .unwrap();
    assert_eq!(sparse.messages, full.messages);
    let candidate = crate::prepare_window(input, &model).await.unwrap();
    assert_eq!(candidate.candidate.projection.messages, full.messages);
    assert_eq!(
        candidate
            .sources
            .iter()
            .map(|entry| entry.ordinal)
            .collect::<Vec<_>>(),
        vec![0, 2, 3]
    );
    assert!(
        sparse
            .messages
            .iter()
            .any(|message| message.replay.is_some())
    );
    assert!(sparse.messages.iter().any(|message| {
        message.role == "tool"
            && message.call_id.as_deref() == Some("interrupted-call")
    }));
    assert_eq!(
        sparse.materialization.source_digest,
        full.materialization.source_digest
    );
    assert!(
        sparse
            .messages
            .iter()
            .any(|m| m.content.contains("ordinal=3"))
    );
    let mut stale = covers[0].clone();
    stale.recovery_revision += 1;
    let stale_covers = [stale];
    let stale_input = PrepareWindowInput {
        window: SourceWindow {
            valid_covers: &stale_covers,
            ..input.window
        },
        ..input
    };
    assert!(matches!(
        materialize(&stale_input, &model),
        Err(WindowFailure::InvalidCover)
    ));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn archive_scale_keeps_active_allocation_and_absolute_sources(
        archive in 3usize..100_000_001,
    ) {
        let (builder, system, session) = fixture();
        let model = crate::test_support::CountingModel;
        let first = builder.materialize_frozen(&session, &system.assemble(),
            &system.render_runtime("runtime"), &[], &model, "test").unwrap();
        let mut cached = first.materialization;
        cached.entries.clear();
        cached.source_count = archive;
        cached.runtime.clear();
        let mut recovery = session.recovery.clone();
        recovery.sources.clear();
        recovery.materialization_epoch = cached.epoch;
        let messages = [Message::text("user", "固定活动尾部")];
        let mut entry = session.recovery.sources[2].clone();
        entry.ordinal = archive;
        entry.reference.digest = crate::digest(&messages);
        let sources = [entry];
        let segments = [SourceSegment { start: archive, messages: &messages, sources: &sources }];
        let covers = [cover(&session, &cached)];
        let input = PrepareWindowInput {
            window: SourceWindow {
                session: session.id, project: &session.recovery.project.id,
                context_revision: session.context_revision,
                recovery_revision: recovery.revision, epoch: cached.epoch,
                absolute_total: archive + 1, segments: &segments,
                summaries: &[], recovery: &recovery,
                materialization: Some(&cached), valid_covers: &covers,
                read_set: SourceReadSet { view: None, entities: &[] },
            }, builder: &builder, system: &system, live: "runtime", tools: &[], model: "test",
        };
        let result = materialize(&input, &model).unwrap();
        prop_assert_eq!(result.materialization.entries.len(), 1);
        prop_assert_eq!(result.materialization.entries[0].ordinal, archive);
        prop_assert_eq!(result.messages.len(), 5);
        prop_assert!(result.materialization.entries.capacity() <= 4);
        prop_assert_eq!(sources[0].ordinal, archive);
        let missing = PrepareWindowInput {
            window: SourceWindow { segments: &[], ..input.window }, ..input
        };
        prop_assert!(matches!(materialize(&missing, &model), Err(WindowFailure::MissingSource(_))));
        let initial = PrepareWindowInput {
            window: SourceWindow { materialization: None, ..input.window }, ..input
        };
        prop_assert!(matches!(materialize(&initial, &model), Err(WindowFailure::MissingSource(0))));
    }
}

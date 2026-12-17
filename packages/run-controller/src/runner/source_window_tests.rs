//! 2026-12-12：归档超过计算准入上限后，真实 Prepare 仍持有活动窗口。
use super::*;
use composition_host::compute::ComputePool;
use std::rc::Rc;

const ARCHIVE_MESSAGES: usize = 65;
const COVERED_USER: usize = 1;
const MIB: usize = 1024 * 1024;
const COMPUTE_LIMIT: usize = 16 * MIB;
const INPUT_BUDGET: usize = 128 * 1024;

fn session(messages: Vec<Message>) -> Session {
    Session {
        id: 4,
        messages,
        summaries: vec![],
        recovery: RecoveryState::default(),
        context_tokens: 0,
        context_revision: 1,
    }
}

fn seed_archive(engine: &mut Engine) -> Prepared {
    engine.models.insert("test".into(), Rc::new(DemoModel));
    engine.available_models = vec!["test".into()];
    // 模型预算同时包含真实工具目录；计算载荷仍保持默认16MiB。
    engine.config.context_limit = INPUT_BUDGET + 1024 + 512;
    engine.config.output_reserve = 1024;
    engine.snapshot.sessions.insert(
        4,
        session(vec![Message::text("user", "small initial request")]),
    );
    let catalog = engine.tools.snapshot();
    let initial = engine.prepare(3, catalog, None, None).unwrap();
    assert!(initial.session.is_some());
    assert!(initial.window.is_none());
    assert_eq!(initial.builder.budget().unwrap(), INPUT_BUDGET);
    assert!(initial.replay_domain.is_none());

    // 大正文先于物化存在；发布后只追加新消息，保持来源指纹真实。
    let mut messages: Vec<_> = (0..ARCHIVE_MESSAGES)
        .map(|ordinal| {
            if ordinal == COVERED_USER {
                return Message::text("user", "retain inside summary range");
            }
            Message::text("assistant", "x".repeat(MIB))
        })
        .collect();
    let source_digest = digest(&messages);
    messages.push(Message::text("user", "retained baseline tail"));
    let mut archived = session(messages);
    archived.summaries.push(Summary {
        start: 0,
        end: ARCHIVE_MESSAGES,
        source_digest,
        text: "Archived tool observations have been summarized.".into(),
        generator: "test".into(),
        active: true,
    });
    engine.snapshot.sessions.insert(4, archived);
    // 使用生产恢复顺序：初始化项目、同步来源、重建，再冻结选择。
    engine.prepare_recovery(3).unwrap();
    let source = engine.snapshot.sessions.get_mut(&4).unwrap();
    source.recovery.tool_selection = initial.selection.clone();
    let tools = magumu_tools_provider::object::project(&initial.request.tools);
    let mut system = initial.system.clone();
    if let Some(runtime) = system.runtime.as_mut() {
        runtime.tools = tools.iter().map(|tool| tool.name.clone()).collect();
    }
    let baseline = initial
        .builder
        .materialize_frozen(
            source,
            &system.assemble(),
            &system.render_runtime(&initial.live),
            &tools,
            &DemoModel,
            &initial.model_name,
        )
        .expect("完整归档与有效摘要必须能生成真实物化基线");
    assert_eq!(baseline.materialization.source_count, ARCHIVE_MESSAGES + 1);
    assert!(
        baseline
            .materialization
            .entries
            .iter()
            .all(|entry| entry.ordinal == COVERED_USER
                || entry.ordinal >= ARCHIVE_MESSAGES)
    );
    assert!(baseline.materialization.m0.len() < MIB);
    assert!(baseline.materialization.m1.len() < MIB);
    assert!(baseline.tokens < INPUT_BUDGET * 4 / 5);
    source.recovery.materialization_epoch = baseline.materialization.epoch;
    let mut materialization = baseline.materialization;
    materialization.last_used_ms = now_ms();
    source.recovery.stats.measured_input_tokens = baseline.tokens;
    source.recovery.stats.input_budget_tokens = INPUT_BUDGET;
    source.recovery.materialized = Some(materialization);
    source
        .messages
        .push(Message::text("user", "new active request"));
    source.context_revision += 1;
    assert!(!initial.builder.reclaim_opportunity(source).unwrap());
    initial
}

fn prepare_active(engine: &mut Engine) -> Prepared {
    let catalog = engine.tools.snapshot();
    let prepared = engine.prepare(3, catalog, None, None).unwrap();
    assert!(
        prepared.session.is_none(),
        "有效物化的普通 Prepare 必须沿窗口路径，检查 system/tools 指纹"
    );
    assert!(prepared.replay_domain.is_none());
    let window = prepared.window.as_ref().expect("真实 Prepare 应签发窗口");
    let source = &engine.snapshot.sessions[&4];
    let archived_bytes: usize = source
        .messages
        .iter()
        .map(|message| message.content.len())
        .sum();
    let loaded_messages_bytes: usize = window
        .segments
        .iter()
        .flat_map(|segment| &segment.messages)
        .map(|message| message.content.len())
        .sum();
    assert!(archived_bytes > 64 * MIB);
    assert!(loaded_messages_bytes < MIB);
    assert!(loaded_messages_bytes < archived_bytes / 64);
    assert!(crate::compute_payload::capacity(&prepared) < COMPUTE_LIMIT);
    assert_eq!(window.absolute_total, ARCHIVE_MESSAGES + 2);
    assert_eq!(window.valid_covers[0].end, ARCHIVE_MESSAGES + 1);
    let selected: Vec<_> = window
        .segments
        .iter()
        .flat_map(|segment| &segment.sources)
        .collect();
    assert_eq!(selected.len(), 3);
    let ordinals = std::iter::once(COVERED_USER).chain(ARCHIVE_MESSAGES..);
    for (entry, ordinal) in selected.iter().zip(ordinals) {
        assert_eq!(entry.ordinal, ordinal);
        assert_eq!(*entry, &source.recovery.sources[ordinal]);
        assert_eq!(entry.reference.session, 4);
        assert_eq!(entry.reference.message, (ordinal + 1) as u64);
    }
    let frozen = freeze_source_window(
        source,
        &prepared.builder,
        &prepared.system,
        &prepared.request.tools,
        &prepared.model_name,
    )
    .unwrap()
    .expect("相同生产输入必须能够再次冻结窗口");
    assert_eq!(
        serde_json::to_value(frozen.publication().sources).unwrap(),
        serde_json::to_value(window.publication().sources).unwrap(),
    );
    let proof = window.publication();
    verify_window_publication(source, &proof).unwrap();
    prepared
}

fn compare_projection(
    engine: &mut Engine,
    input: crate::runner::worker::projection_input::PreparedProjection,
) {
    let crate::runner::worker::projection_input::PreparedProjection::Window(
        input,
    ) = input
    else {
        panic!("真实 Compute 准入必须保留 Window 输入")
    };
    assert!(input.replay_domain.is_none());
    let segments = input.work.borrowed_segments();
    let covers = input.work.borrowed_covers();
    let actual = crate::context::prepare_source_window(
        magumu_context::PrepareWindowInput {
            window: input.work.borrowed(&segments, &covers),
            builder: &input.builder,
            system: &input.system,
            live: &input.live,
            tools: &input.tools,
            model: &input.model,
        },
        &DemoModel,
    )
    .expect("实际窗口必须通过原模型计数与重放");
    let source = engine.snapshot.sessions.get_mut(&4).unwrap();
    let expected = input
        .builder
        .materialize_frozen(
            source,
            &input.system.assemble(),
            &input.system.render_runtime(&input.live),
            &input.tools,
            &DemoModel,
            &input.model,
        )
        .unwrap();
    // 只比较模型可见消息；候选时间及重建原因独立于请求正文。
    assert_eq!(
        serde_json::to_value(&actual.messages).unwrap(),
        serde_json::to_value(&expected.messages).unwrap(),
    );
    let proof = input.work.publication();
    verify_window_publication(source, &proof).unwrap();
    source.context_revision += 1;
    assert!(matches!(
        verify_window_publication(source, &proof),
        Err(Error::Conflict { .. })
    ));
    source.context_revision -= 1;
    source.recovery.materialization_epoch += 1;
    assert!(matches!(
        verify_window_publication(source, &proof),
        Err(Error::Conflict { .. })
    ));
    source.recovery.materialization_epoch -= 1;
    verify_window_publication(source, &proof).unwrap();
}

#[tokio::test]
async fn production_prepare_keeps_large_archive_outside_compute_payload() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let application = engine.client.application();
            // 即使同步种子或断言失败，也先关闭 fixture 所属 Application。
            let prepared =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drop(seed_archive(&mut engine));
                    engine.durable_history = true;
                    let prepared = prepare_active(&mut engine);
                    assert!(prepared.frozen.is_none());
                    prepared
                }));
            let pool = ComputePool::new(1, 2, 2, COMPUTE_LIMIT).unwrap();
            let outcome = match prepared {
                Ok(prepared) => {
                    let admitted =
                        crate::runner::worker::projection_input::prepare(
                            pool.clone(),
                            prepared,
                        )
                        .await;
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                        || {
                            let (prepared, input) = admitted.expect(
                                "16 MiB 计算配额必须接纳真实 Prepared 窗口",
                            );
                            assert!(prepared.session.is_none());
                            compare_projection(&mut engine, input);
                        },
                    ))
                }
                Err(panic) => Err(panic),
            };
            pool.close().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
            if let Err(panic) = outcome {
                std::panic::resume_unwind(panic);
            }
        })
        .await;
}

#[tokio::test]
async fn production_prepare_folds_large_summary_covered_cold_history() {
    tokio::task::LocalSet::new()
        .run_until(check_cold_history())
        .await;
}

async fn check_cold_history() {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let application = engine.client.application();
    let pool = ComputePool::new(1, 2, 2, COMPUTE_LIMIT).unwrap();
    let result = std::panic::AssertUnwindSafe(async {
        drop(seed_archive(&mut engine));
        engine.durable_history = true;
        for reason in [
            MaterializationReason::ModelChanged,
            MaterializationReason::ToolsChanged,
        ] {
            check_cold_history_for(&mut engine, &pool, reason).await;
        }
    });
    let result = futures_util::FutureExt::catch_unwind(result).await;
    pool.close().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

async fn check_cold_history_for(
    engine: &mut Engine,
    pool: &ComputePool,
    reason: MaterializationReason,
) {
    use crate::runner::worker::projection_input::{self, PreparedProjection};

    let source = engine.snapshot.sessions.get_mut(&4).unwrap();
    let cache = source.recovery.materialized.as_mut().unwrap();
    let original = cache.clone();
    match reason {
        MaterializationReason::ModelChanged => cache.model = "old-model".into(),
        MaterializationReason::ToolsChanged => cache.tools_digest ^= 1,
        _ => unreachable!(),
    }
    let prepared = engine
        .prepare(3, engine.tools.snapshot(), None, None)
        .unwrap();
    assert!(prepared.session.is_none());
    assert!(prepared.frozen.is_some());
    assert!(prepared.cold_fold.is_some());
    assert!(crate::compute_payload::capacity(&prepared) < COMPUTE_LIMIT);

    let (_, PreparedProjection::Window(input)) =
        projection_input::prepare(pool.clone(), prepared)
            .await
            .unwrap()
    else {
        panic!("cold fold must use a sparse source window");
    };
    compare_cold_fold(engine, &input, reason);
    engine
        .snapshot
        .sessions
        .get_mut(&4)
        .unwrap()
        .recovery
        .materialized = Some(original);
}

fn compare_cold_fold(
    engine: &mut Engine,
    input: &crate::components::context::WindowProjection,
    reason: MaterializationReason,
) {
    let ordinals: Vec<_> = input
        .work
        .segments
        .iter()
        .flat_map(|segment| segment.sources.iter().map(|source| source.ordinal))
        .collect();
    assert_eq!(
        ordinals,
        [COVERED_USER, ARCHIVE_MESSAGES, ARCHIVE_MESSAGES + 1]
    );
    assert_eq!(input.work.absolute_total, ARCHIVE_MESSAGES + 2);
    let source = engine.snapshot.sessions.get_mut(&4).unwrap();
    source.recovery.tool_selection = input.work.recovery.tool_selection.clone();
    let expected = input
        .builder
        .materialize_frozen(
            source,
            &input.system.assemble(),
            &input.system.render_runtime(&input.live),
            &input.tools,
            &DemoModel,
            &input.model,
        )
        .unwrap();
    let actual = crate::components::context::materialize_cold(
        &input.builder,
        input,
        &DemoModel,
    )
    .unwrap();
    assert_eq!(actual.messages, expected.messages);
    assert_eq!(actual.tokens, expected.tokens);
    let mut materialized = actual.materialization;
    assert_eq!(materialized.reason, reason);
    assert_eq!(
        materialized.epoch,
        source.recovery.materialization_epoch + 1
    );
    assert_eq!(materialized.m1, HISTORY_SINCE_EMPTY);
    materialized.last_used_ms = expected.materialization.last_used_ms;
    assert_eq!(
        serde_json::to_value(materialized).unwrap(),
        serde_json::to_value(expected.materialization).unwrap(),
    );
    let proof = input.work.publication();
    verify_prepared_publication(source, &proof, true).unwrap();
    source.recovery.revision += 1;
    assert!(matches!(
        verify_prepared_publication(source, &proof, true),
        Err(Error::Conflict { .. })
    ));
    source.recovery.revision -= 1;
    source.summaries[0].text.push('!');
    assert!(matches!(
        verify_prepared_publication(source, &proof, true),
        Err(Error::Recovery(RecoveryError::SourceChanged))
    ));
    source.summaries[0].text.pop();
}

#[tokio::test]
async fn uncovered_durable_prepare_skips_clone_only_on_proven_rejection() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let application = engine.client.application();
            let check = std::panic::AssertUnwindSafe(
                check_uncovered_admission(&mut engine, application.compute()),
            );
            let result = futures_util::FutureExt::catch_unwind(check).await;
            application.shutdown().await.unwrap();
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        })
        .await;
}

async fn check_uncovered_admission(engine: &mut Engine, pool: ComputePool) {
    use crate::runner::worker::projection_input::{self, PreparedProjection};

    engine.models.insert("test".into(), Rc::new(DemoModel));
    engine.available_models = vec!["test".into()];
    engine.durable_history = true;
    engine.snapshot.sessions.insert(
        4,
        session(vec![Message::text("user", "uncovered history"); 6]),
    );
    let prepared = engine
        .prepare(3, engine.tools.snapshot(), None, None)
        .unwrap();
    assert_eq!(prepared.frozen.as_ref().unwrap().range, 0..2);
    assert!(prepared.full_session().is_ok());
    assert!(matches!(
        projection_input::prepare(pool.clone(), prepared).await,
        Ok((_, PreparedProjection::Full(_)))
    ));

    let limit = pool.max_payload_bytes();
    let mut messages = vec![Message::text("user", "uncovered history"); 6];
    messages[0].content = "x".repeat(limit + 1);
    engine.snapshot.sessions.insert(4, session(messages));
    let prepared = engine
        .prepare(3, engine.tools.snapshot(), None, None)
        .unwrap();
    let frozen = prepared.frozen.as_ref().unwrap();
    assert_eq!(frozen.range, 0..2);
    assert_eq!(frozen.rejected_projection_bytes, Some(limit + 1));
    assert!(prepared.session.is_none());
    assert!(prepared.window.is_none());
    assert!(!prepared.compress);
    assert!(matches!(
        projection_input::prepare(pool, prepared).await,
        Err(Error::Compute(crate::ComputeError::PayloadTooLarge))
    ));
}

#[tokio::test]
async fn summary_preflight_folds_candidate_without_copying_large_archive() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let application = engine.client.application();
            let pool = ComputePool::new(1, 2, 2, COMPUTE_LIMIT).unwrap();
            let check = std::panic::AssertUnwindSafe(
                check_candidate_preflight(&mut engine, &pool),
            );
            let result = futures_util::FutureExt::catch_unwind(check).await;
            pool.close().await.unwrap();
            application.shutdown().await.unwrap();
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        })
        .await;
}

async fn check_candidate_preflight(engine: &mut Engine, pool: &ComputePool) {
    use crate::runner::worker::{
        projection_input::PreparedProjection, summary_candidate_projection,
    };

    drop(seed_archive(engine));
    engine.durable_history = true;
    let source = engine.snapshot.sessions.get_mut(&4).unwrap();
    let summary = extend_candidate_archive(source);
    source.recovery.materialized.as_mut().unwrap().model = "old-model".into();
    let prepared = engine
        .prepare(3, engine.tools.snapshot(), None, None)
        .unwrap();
    assert!(prepared.cold_fold.is_some());
    let epoch = prepared.recovery().unwrap().materialization_epoch;
    let (reply, confirmed) = oneshot::channel();
    engine.worker(WorkerEvent::SummaryCandidateBase {
        run: 3,
        binding: prepared.summary_binding(1).unwrap(),
        previous_epoch: epoch,
        summary: Box::new(summary.clone()),
        reply,
    });
    let candidate = confirmed.await.unwrap().unwrap();
    let PreparedProjection::Window(input) =
        summary_candidate_projection(&prepared, candidate, &summary)
    else {
        panic!("candidate preflight must select a sparse window");
    };

    let source = engine.snapshot.sessions.get_mut(&4).unwrap();
    assert_eq!(source.summaries.len(), 1);
    assert!(crate::compute_payload::capacity(source) > COMPUTE_LIMIT);
    let original_cache = source.recovery.materialized.take();
    source.summaries.push(summary.clone());
    let expected = input
        .builder
        .materialize_frozen(
            source,
            &input.system.assemble(),
            &input.system.render_runtime(&input.live),
            &input.tools,
            &DemoModel,
            &input.model,
        )
        .unwrap();
    source.summaries.pop();
    source.recovery.materialized = original_cache;
    source.context_revision += 1;
    assert!(matches!(
        engine.summary_candidate_base(
            3,
            &prepared.summary_binding(1).unwrap(),
            epoch,
            &summary,
        ),
        Err(Error::Conflict { .. })
    ));

    let bytes = input.compute_payload_bytes().unwrap();
    let actual = pool
        .run(bytes, move || {
            crate::components::context::materialize_cold(
                &input.builder,
                &input,
                &DemoModel,
            )
        })
        .await
        .expect("16 MiB quota must admit the sparse candidate")
        .unwrap();
    assert_eq!(actual.messages, expected.messages);
    assert_eq!(actual.tokens, expected.tokens);
    assert_eq!(actual.materialization.summaries_count, 2);
    assert_eq!(
        actual.materialization.summaries_digest,
        expected.materialization.summaries_digest,
    );
    let ordinals: Vec<_> = actual
        .materialization
        .entries
        .iter()
        .map(|entry| entry.ordinal)
        .collect();
    assert_eq!(
        ordinals,
        [
            COVERED_USER,
            ARCHIVE_MESSAGES,
            ARCHIVE_MESSAGES + 1,
            summary.end,
            summary.end + 1,
        ],
    );
    assert!(actual.messages.windows(2).any(|pair| {
        pair[0].calls.iter().any(|call| call.id == "pair")
            && pair[1].call_id.as_deref() == Some("pair")
    }));
}

fn extend_candidate_archive(source: &mut Session) -> Summary {
    source
        .messages
        .push(Message::text("assistant", "superseded tail"));
    let end = source.messages.len();
    let mut calling = Message::text("assistant", "retained tool call");
    calling.run = Some(3);
    calling.calls.push(magumu_session_api::ToolCall {
        id: "pair".into(),
        name: "fs.list".into(),
        arguments: serde_json::json!({}),
    });
    let mut result = Message::text("tool", "retained tool result");
    result.run = Some(3);
    result.call_id = Some("pair".into());
    source.messages.extend([calling, result]);
    source.context_revision += 1;
    Summary {
        start: 0,
        end,
        source_digest: digest(&source.messages[..end]),
        text: "New candidate includes the superseded tail.".into(),
        generator: "test".into(),
        active: true,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn confirmed_summary_slots_preserve_originals_and_reject_stale_grants() {
    use magumu_session_api::history_access::HistoryReadCheck;

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            engine.models.insert("test".into(), Rc::new(DemoModel));
            engine.available_models = vec!["test".into()];
            engine.durable_history = true;
            let mut history = session(vec![
                Message::text("assistant", "covered original"),
                Message::text("user", "covered user"),
                Message::text("user", "tail one"),
                Message::text("user", "tail two"),
                Message::text("user", "tail three"),
                Message::text("user", "tail four"),
            ]);
            history.summaries.push(Summary {
                start: 0,
                end: 2,
                source_digest: digest(&history.messages[..2]),
                text: "summary".into(),
                generator: "test".into(),
                active: true,
            });
            let originals = history.messages.clone();
            engine.snapshot.sessions.insert(4, history);
            let unconfirmed = engine
                .prepare(3, engine.tools.snapshot(), None, None)
                .unwrap();
            assert!(
                unconfirmed
                    .frozen
                    .unwrap()
                    .confirmed_summary_slots
                    .is_empty()
            );
            engine.confirmed_source_heads.insert(4, 2);
            let prepared = engine
                .prepare(3, engine.tools.snapshot(), None, None)
                .unwrap();
            let window = prepared.window.as_ref().unwrap();
            assert_eq!(window.absolute_total, originals.len());
            assert_eq!(
                window
                    .publication()
                    .sources
                    .iter()
                    .map(|source| source.ordinal)
                    .collect::<Vec<_>>(),
                [1, 2, 3, 4, 5]
            );
            let archived =
                &prepared.frozen.as_ref().unwrap().confirmed_summary_slots;
            let [slot] = archived.as_slice() else {
                panic!("expected only the covered assistant slot")
            };
            assert_eq!(slot.entry().ordinal, 0);
            assert_eq!(
                slot.entry().reference.digest,
                magumu_context::digest(&originals[..1]),
            );
            let agent = engine.snapshot.runs[&3].agent;
            let grant = engine
                .history_read_grant(&HistoryReadCheck {
                    agent,
                    expected: None,
                    sources: vec![],
                })
                .unwrap();
            let check = HistoryReadCheck {
                agent,
                expected: Some(grant),
                sources: vec![slot.entry().clone()],
            };
            engine.history_read_grant(&check).unwrap();
            engine.snapshot.approval.revision += 1;
            assert!(matches!(
                engine.history_read_grant(&check),
                Err(Error::Conflict { .. })
            ));
            engine.snapshot.approval.revision -= 1;
            let source = engine.snapshot.sessions.get_mut(&4).unwrap();
            source
                .messages
                .push(Message::text("user", "concurrent append"));
            source.context_revision += 1;
            assert_eq!(&source.messages[..originals.len()], &originals);
            assert!(matches!(
                engine.history_read_grant(&check),
                Err(Error::Conflict { .. })
            ));
            engine.client.application().shutdown().await.unwrap();
        })
        .await;
}

#[test]
fn source_window_reads_only_selected_absolute_ranges() {
    let mut session = session(
        (0..5)
            .map(|n| Message::text("assistant", n.to_string()))
            .collect(),
    );
    session.recovery.project.id = "source-window".into();
    magumu_context::register_appended_sources([&mut session]).unwrap();
    let cover = cold_fold::complete_cover(&session).unwrap().unwrap();
    let mut reads = Vec::new();
    let window = assemble_source_window(
        &session.recovery,
        session.messages.len(),
        cover.clone(),
        [0, 1, 4],
        None,
        |range| {
            reads.push(range.clone());
            Ok(session.messages[range].to_vec())
        },
    )
    .unwrap();
    assert_eq!(reads, [0..2, 4..5]);
    assert_eq!(window.absolute_total, 5);
    assert_eq!(window.segments[1].sources[0].ordinal, 4);
    assert_eq!(window.segments[1].messages, session.messages[4..]);
    assert!(matches!(
        assemble_source_window(&session.recovery, 5, cover, [1], None, |_| {
            Ok(Vec::new())
        }),
        Err(Error::Recovery(RecoveryError::MissingSource))
    ));
}

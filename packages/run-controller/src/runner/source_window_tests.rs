//! 2026-12-12：归档超过计算准入上限后，真实 Prepare 仍持有活动窗口。
use super::*;
use composition_host::compute::ComputePool;
use std::rc::Rc;

const ARCHIVE_MESSAGES: usize = 64;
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
        .map(|_| Message::text("assistant", "x".repeat(MIB)))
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
            .all(|entry| { entry.ordinal >= ARCHIVE_MESSAGES })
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
    assert_eq!(selected.len(), 2);
    for (entry, ordinal) in selected.iter().zip(ARCHIVE_MESSAGES..) {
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
                    prepare_active(&mut engine)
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

use super::*;

#[tokio::test]
async fn usage_attribution_preserves_frozen_request_and_layout() {
    let mut prepared = fixture();
    prepared.request.messages =
        prepared.full_session().unwrap().messages.clone();
    let expected = crate::ContextUsage::attribute(
        &prepared.request,
        37,
        prepared.builder.limit,
        prepared.builder.output_reserve,
        prepared.builder.budget().unwrap(),
        crate::context_usage::UsageLayout {
            materialized: false,
            runtime: None,
            run: Some(11),
            draft: None,
        },
    )
    .unwrap();
    let original = serde_json::to_value(&prepared.request).unwrap();
    // Archived content is unrelated to usage of the actual model request.
    let archive = "x".repeat(3 * 1024 * 1024);
    prepared
        .session
        .as_mut()
        .unwrap()
        .messages
        .push(Message::text("assistant", archive));
    let pool = ComputePool::new(1, 2, 2, 2 * 1024 * 1024).unwrap();
    let returned = attribute_usage(pool.clone(), prepared, 37, false, None, 11)
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(&returned.request).unwrap(), original);
    let archived = returned.full_session().unwrap().messages.last().unwrap();
    assert_eq!(archived.content.len(), 3 * 1024 * 1024);
    assert_eq!(
        serde_json::to_value(&returned.context_usage).unwrap(),
        serde_json::to_value(Some(expected)).unwrap(),
    );
    pool.close().await.unwrap();
}

fn fixture() -> Prepared {
    Prepared {
        role: "reviewer".into(),
        replay_domain: None,
        failover: vec!["fallback".into()],
        request_index: 3,
        selection: crate::capability::Selection::default(),
        summary_models: vec![(
            "summary".into(),
            ContextBuilder {
                limit: 8192,
                output_reserve: 1024,
                margin: 128,
            },
            Some(1024),
        )],
        summary_thinking: None,
        compression_timeout: None,
        context_usage: Some(ContextUsage {
            input: 1,
            capacity: 8192,
            output_reserve: 1024,
            input_budget: 7040,
            estimated_parts: true,
            segments: Vec::with_capacity(16),
        }),
        workspace: std::path::PathBuf::new().into(),
        instructions: Some(crate::instructions::InstructionInventory {
            generation: 2,
            digest: "frozen".into(),
            sources: Vec::with_capacity(16),
        }),
        binding_revision: 11,
        policy_revision: 13,
        request: ModelRequest {
            audit: None,
            thinking: None,
            cache_key: None,
            messages: vec![],
            tools: vec![],
            output_limit: None,
        },
        session: Some(Session {
            recovery: RecoveryState::default(),
            id: 7,
            messages: vec![Message::text("user", "owned projection")],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 17,
        }),
        window: None,
        cold_fold: None,
        frozen: None,
        builder: ContextBuilder {
            limit: 8192,
            output_reserve: 1024,
            margin: 128,
        },
        compress: false,
        over_budget: false,
        system: PromptInstructions::default(),
        live: "frozen-live".into(),
        model_name: "fixture-model".into(),
    }
}

#[tokio::test]
async fn failed_usage_compute_preserves_unpublished_session_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let prepared = fixture();
            let session = prepared.full_session().unwrap().clone();
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let projected = prepared
                .builder
                .materialize_frozen(
                    &session,
                    "",
                    &prepared.live,
                    &[],
                    &DemoModel,
                    "test",
                )
                .unwrap();
            engine.snapshot.sessions.insert(7, session.clone());
            engine.controls.get_mut(&3).unwrap().context_materialization =
                Some(crate::request_control::PendingContext {
                    session: 7,
                    revision: session.context_revision,
                    epoch: session.recovery.materialization_epoch,
                    materialization: Some(Box::new(projected.materialization)),
                });
            let before =
                serde_json::to_value(&engine.snapshot.sessions[&7]).unwrap();
            let pool = ComputePool::new(1, 2, 2, 2 * 1024 * 1024).unwrap();
            pool.close().await.unwrap();
            let result =
                attribute_usage(pool, prepared, 37, true, Some(0), 11).await;
            assert!(matches!(
                result,
                Err(Error::Compute(ComputeError::Closed))
            ));
            assert_eq!(
                serde_json::to_value(&engine.snapshot.sessions[&7]).unwrap(),
                before,
            );
            assert!(
                engine.snapshot.sessions[&7].recovery.materialized.is_none()
            );
            assert!(engine.controls[&3].context_materialization.is_some());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn projection_input_copies_on_compute_and_preserves_prepared() {
    let compute = ComputePool::new(1, 2, 2, 1024 * 1024).unwrap();
    let main = std::thread::current().id();
    let (sent, receive) = tokio::sync::oneshot::channel();
    let prepared = fixture();
    let original = serde_json::to_value(&prepared.session).unwrap();
    let (prepared, input) =
        prepare_with(compute.clone(), prepared, move || {
            sent.send(std::thread::current().id()).unwrap();
        })
        .await
        .unwrap();
    assert_ne!(receive.await.unwrap(), main);
    assert_eq!(serde_json::to_value(&prepared.session).unwrap(), original);
    let PreparedProjection::Full(input) = input else {
        panic!("完整输入夹具必须保持Full投影");
    };
    assert_eq!(serde_json::to_value(input.session).unwrap(), original);
    assert_eq!(input.role.as_deref(), Some(prepared.role.as_str()));
    assert_eq!(input.model, prepared.model_name);
    assert_eq!(input.live, prepared.live);
    assert_eq!(prepared.binding_revision, 11);
    assert_eq!(prepared.policy_revision, 13);
    assert_eq!(prepared.request_index, 3);
    assert_eq!(prepared.instructions.unwrap().generation, 2);
    assert_eq!(prepared.summary_models[0].0, "summary");
    compute.close().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn prepared_projection_counts_all_owned_metadata_and_reservations() {
    let mut prepared = fixture();
    prepared.failover = Vec::with_capacity(1024);
    let baseline = crate::compute_payload::capacity(&prepared);
    assert!(baseline >= 1024 * std::mem::size_of::<String>());
    prepared
        .selection
        .tools
        .push(crate::capability::ResolvedTool {
            name: "fixture".into(),
            sources: vec![vec![crate::capability::Source {
                name: String::with_capacity(2 * 1024 * 1024),
                revision: 1,
                instance: 1,
            }]],
        });
    assert!(
        crate::compute_payload::capacity(&prepared)
            >= baseline + 2 * 1024 * 1024
    );
    let compute = ComputePool::new(1, 1, 1, 1024 * 1024).unwrap();
    let error = prepare(compute.clone(), prepared).await.err().unwrap();
    assert_eq!(error, Error::Compute(crate::ComputeError::PayloadTooLarge));
    assert_eq!(compute.status().active, 0);
    compute.close().await.unwrap();
}

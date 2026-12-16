use super::*;
use crate::{
    ContextBuilder, ContextModel, FrozenProjectionInput, ToolCall, synchronize,
};
use magumu_session_api::ModelReplay;
use proptest::prelude::*;

fn fixture(size: usize, last_tool: bool) -> crate::Session {
    let call = |run, body: String| {
        let mut message = Message::text("assistant", body);
        message.run = Some(run);
        message.calls = ["done", "missing"]
            .into_iter()
            .map(|id| ToolCall {
                id: id.into(),
                name: "test".into(),
                arguments: serde_json::json!({"unicode": "证据"}),
            })
            .collect();
        message.replay = Some(ModelReplay {
            domain: "responses".into(),
            items: vec![serde_json::json!({"type": "reasoning"})],
            summary: vec!["reasoning".into()],
        });
        message
    };
    let receipt = |run| {
        let mut message = Message::text(
            "tool",
            serde_json::json!({
                "ok": true,
                "result": {"content": "证据".repeat(size)},
            })
            .to_string(),
        );
        message.run = Some(run);
        message.call_id = Some("done".into());
        message
    };
    let mut messages = vec![
        call(20, "助手".repeat(size)),
        receipt(20),
        Message::text("user", "interrupted tool group"),
        call(21, "hidden assistant".into()),
        receipt(21),
        call(22, "fresh owner".into()),
        receipt(22),
    ];
    if !last_tool {
        messages.push(Message::text("user", "closing user message"));
    }
    let mut session = crate::Session {
        id: 40,
        messages,
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    };
    synchronize(&mut session).unwrap();
    session
        .recovery
        .deleted_sources
        .push(session.recovery.sources[3].reference.message);
    session
}

fn segment(
    session: &crate::Session,
    start: usize,
    end: usize,
) -> SourceSegment<'_> {
    SourceSegment {
        start,
        messages: &session.messages[start..end],
        sources: &session.recovery.sources[start..end],
    }
}

fn scan(
    session: &crate::Session,
    page_size: usize,
) -> FrozenProjectionPlan<'_> {
    let mut scan = FrozenProjectionScan::new(
        session.id,
        &session.recovery,
        &session.summaries,
        session.messages.len(),
        &[],
    )
    .unwrap();
    for start in (0..session.messages.len()).step_by(page_size) {
        scan.push_page(segment(
            session,
            start,
            (start + page_size).min(session.messages.len()),
        ))
        .unwrap();
    }
    scan.finish().unwrap()
}

fn project(
    plan: &FrozenProjectionPlan<'_>,
    session: &crate::Session,
    level: ProjectionDegradation,
    page_size: usize,
) -> Vec<ProjectedHistoryMessage> {
    let mut pass = plan.pass(level);
    let mut history = Vec::new();
    for start in (0..session.messages.len()).step_by(page_size) {
        history.extend(
            pass.push_page(segment(
                session,
                start,
                (start + page_size).min(session.messages.len()),
            ))
            .unwrap(),
        );
    }
    history.extend(pass.finish().unwrap());
    history
}

#[derive(Default)]
struct ProbeCounter(std::cell::RefCell<Vec<Vec<Message>>>);

impl crate::ContextModel for ProbeCounter {
    fn input_tokens(
        &self,
        messages: &[Message],
        _: &[ToolSpec],
    ) -> Result<usize> {
        self.0.borrow_mut().push(messages.to_vec());
        Ok(messages.iter().map(|m| m.content.len()).sum())
    }
}

proptest! {
    #[test]
    fn every_probe_matches_dense_across_page_boundaries(
        size in 480usize..1300,
        scan_page in 1usize..9,
        pass_page in 1usize..9,
        budget in 600usize..7000,
        last_tool in any::<bool>(),
    ) {
        let session = fixture(size, last_tool);
        let plan = scan(&session, scan_page);
        let dense_source = FrozenFoldSource::from_session(&session).unwrap();
        prop_assert_eq!(plan.source().source_digest, dense_source.source_digest);
        prop_assert_eq!(plan.source().visibility_digest, dense_source.visibility_digest);
        prop_assert_eq!(plan.source().summaries_digest, dense_source.summaries_digest);

        let builder = ContextBuilder { limit: budget, output_reserve: 0, margin: 0 };
        let counter = ProbeCounter::default();
        let dense = FrozenProjectionInput::from_session(&session, "system", "live", &[])
            .build(&builder, &[], &counter);
        let probes = counter.0.into_inner();
        let mut level = ProjectionDegradation::default();
        let mut tokens;
        let baseline = project(&plan, &session, level, pass_page);
        let mut source_indices = Vec::new();
        for (index, expected) in probes.iter().enumerate() {
            let history = project(&plan, &session, level, pass_page);
            source_indices = [None, None].into_iter().chain(history.iter().map(|m| m.ordinal)).collect();
            prop_assert_eq!(history.len(), baseline.len());
            for (actual, original) in history.iter().zip(&baseline) {
                prop_assert_eq!(actual.ordinal, original.ordinal);
                prop_assert_eq!(actual.degraded, actual.message != original.message);
            }
            let mut messages = plan.probe_prefix("system", "live");
            messages.extend(history.into_iter().map(|entry| entry.message));
            prop_assert_eq!(&messages, expected);
            tokens = messages.iter().map(|message| message.content.len()).sum();
            let next = level.next(tokens, budget);
            prop_assert_eq!(next.is_some(), index + 1 < probes.len());
            if let Some(next) = next {
                level = next;
            }
        }
        if let Ok(dense) = dense {
            prop_assert_eq!(source_indices, dense.source_indices);
        }
    }
}

#[test]
fn folded_request_matches_dense_m0_receipts_and_replay() {
    let session = fixture(900, true);
    let plan = scan(&session, 1);
    let counter = ProbeCounter::default();
    let builder = ContextBuilder {
        limit: 3600,
        output_reserve: 0,
        margin: 0,
    };
    let request = crate::FrozenFoldRequest {
        source: FrozenFoldSource::from_session(&session).unwrap(),
        live: "live",
        tools: &[],
        model: &counter,
        model_name: "demo",
        now: 0,
        reason: crate::MaterializationReason::Initial,
    };
    let input =
        FrozenProjectionInput::from_session(&session, "system", "live", &[]);
    let dense = request.fold(&builder, &input).unwrap();
    let mut level = ProjectionDegradation::default();
    let history = loop {
        let history = project(&plan, &session, level, 2);
        let mut probe = plan.probe_prefix("system", "live");
        probe.extend(history.iter().map(|entry| entry.message.clone()));
        let tokens = counter.input_tokens(&probe, &[]).unwrap();
        let Some(next) = level.next(tokens, builder.limit) else {
            break history;
        };
        level = next;
    };
    let entries: Vec<_> = history
        .iter()
        .filter_map(|item| {
            Some(crate::FrozenProjectionEntry {
                ordinal: item.ordinal?,
                projected: item.degraded.then(|| item.message.clone()),
            })
        })
        .collect();
    let mut folded = plan.folded_prefix("system");
    folded.extend(history.into_iter().map(|entry| entry.message));
    folded.push(runtime_context_message("live"));
    assert_eq!(folded, dense.messages);
    assert_eq!(
        serde_json::to_value(&entries).unwrap(),
        serde_json::to_value(&dense.materialization.entries).unwrap()
    );
    assert!(folded.iter().any(|message| message.replay.is_some()));
    let missing: Vec<_> = folded
        .iter()
        .filter(|message| message.call_id.as_deref() == Some("missing"))
        .map(|message| message.run)
        .collect();
    assert_eq!(missing, [Some(20), Some(21), Some(22)]);
}

#[test]
fn passes_reject_missing_and_changed_frozen_sources() {
    let session = fixture(480, false);
    let plan = scan(&session, 2);
    let mut pass = plan.pass(ProjectionDegradation::default());
    assert!(matches!(
        pass.push_page(segment(&session, 1, 2)),
        Err(Error::Recovery(RecoveryError::MissingSource))
    ));
    assert!(matches!(
        pass.finish(),
        Err(Error::Recovery(RecoveryError::MissingSource))
    ));

    let mut changed = fixture(481, false);
    changed.messages[0].content.push('!');
    let mut pass = plan.pass(ProjectionDegradation::default());
    assert!(matches!(
        pass.push_page(segment(&changed, 0, 1)),
        Err(Error::Recovery(RecoveryError::SourceChanged))
    ));

    let changed = fixture(481, false);
    let mut pass = plan.pass(ProjectionDegradation::default());
    pass.push_page(segment(&changed, 0, changed.messages.len()))
        .unwrap();
    assert!(matches!(
        pass.finish(),
        Err(Error::Recovery(RecoveryError::SourceChanged))
    ));
}

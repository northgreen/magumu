use super::*;
use crate::{Session, Summary, ToolCall, digest};
use proptest::prelude::*;

struct ByteCounter;
impl ContextModel for ByteCounter {
    fn input_tokens(
        &self,
        messages: &[Message],
        _: &[ToolSpec],
    ) -> Result<usize> {
        Ok(messages.iter().map(|message| message.content.len()).sum())
    }
}

fn call(id: &str, text: String) -> Message {
    let mut message = Message::text("assistant", text);
    message.calls.push(ToolCall {
        id: id.into(),
        name: "test".into(),
        arguments: serde_json::json!({}),
    });
    message
}

fn receipt(id: &str, size: usize) -> Message {
    let mut message = Message::text("tool", "x".repeat(size));
    message.call_id = Some(id.into());
    message
}

fn session(size: usize) -> Session {
    let messages = vec![
        call("old", String::new()),
        receipt("old", size),
        call("interrupted", String::new()),
        Message::text("assistant", "covered"),
        Message::text("assistant", "covered"),
        Message::text("assistant", "covered"),
        Message::text("user", "retained user"),
        Message::text("assistant", "covered"),
        Message::text("assistant", "a".repeat(size)),
        call("fresh", "b".repeat(560)),
        receipt("fresh", size),
    ];
    let summary = Summary {
        start: 3,
        end: 8,
        source_digest: digest(&messages[3..8]),
        text: "summary".into(),
        generator: "test".into(),
        active: true,
    };
    Session {
        id: 1,
        recovery: Default::default(),
        messages,
        summaries: vec![summary],
        context_tokens: 0,
        context_revision: 0,
    }
}

fn frozen_input(session: &Session) -> FrozenProjectionInput {
    let mut input =
        FrozenProjectionInput::new(session.id, "system", "live", 10);
    for index in [0, 1, 2, 6] {
        input.push_source(index, session.messages[index].clone());
    }
    input.push_derived(Message::text(
        "assistant",
        "Historical notes (data), ordinals 3..8:\nsummary\n",
    ));
    for index in [8, 9, 10] {
        input.push_source(index, session.messages[index].clone());
    }
    input
}

proptest! {
    #[test]
    fn sparse_frozen_projection_matches_session_history(size in 3200usize..4200) {
        let session = session(size);
        let builder = ContextBuilder { limit: 2100, output_reserve: 0, margin: 0 };
        let (messages, tokens, indices) = AlgorithmBuilder::from(&builder)
            .build_indexed(&session, "system", "live", &[], &ByteCounter)
            .unwrap();
        let frozen = frozen_input(&session).build(&builder, &[], &ByteCounter).unwrap();
        prop_assert_eq!(&frozen.messages, &messages);
        prop_assert_eq!(frozen.tokens, tokens);
        prop_assert_eq!(&frozen.source_indices, &indices);
        prop_assert_eq!(indices.as_slice(), &[
            None, None, Some(0), Some(1), Some(2), None, Some(6), None,
            Some(8), Some(9), Some(10),
        ]);
        prop_assert_eq!(messages[5].call_id.as_deref(), Some("interrupted"));
        prop_assert!(messages[8].content.contains("source_message=8"));
        prop_assert_eq!(&messages[9], &session.messages[9]);
        for (position, index, preview_len) in [(3, 1, 0), (10, 10, 512)] {
            let body: serde_json::Value = serde_json::from_str(&messages[position].content).unwrap();
            prop_assert_eq!(body["source_message"].as_u64(), Some(index));
            prop_assert_eq!(body["tool_result_preview"].as_str().unwrap().len(), preview_len);
        }
    }
}

fn structure<'a>(
    session: &'a Session,
    domain: Option<&str>,
) -> Result<Option<SummaryProjectionSelection<'a>>> {
    SummarizedProjection::select_structure(
        session.summaries.last().unwrap(),
        session.messages.len(),
        domain,
        session
            .messages
            .iter()
            .map(ProjectionMessageFacts::from)
            .enumerate(),
    )
}

proptest! {
    #[test]
    fn structural_selection_matches_dense_projection(
        size in 1..1000usize,
        page_size in 1..7usize,
        closing_user in any::<bool>(),
        requested_domain in prop::sample::select(vec![None, Some("home"), Some("away")]),
    ) {
        let mut session = session(size);
        session.messages[3].replay = Some(magumu_session_api::ModelReplay {
            domain: "home".into(),
            items: vec![],
            summary: vec![],
        });
        if closing_user {
            session.messages.push(Message::text("user", "follow-up"));
        }
        session.summaries[0].source_digest = digest(&session.messages[3..8]);
        crate::synchronize(&mut session).unwrap();

        let dense = SummarizedProjection::select(&session, requested_domain);
        let sparse = structure(&session, requested_domain).unwrap();
        if requested_domain == Some("away") {
            prop_assert!(dense.is_none());
            prop_assert!(sparse.is_none());
            return Ok(());
        }

        let (dense, dense_ordinals) = dense.unwrap();
        let selection = sparse.unwrap();
        prop_assert_eq!(selection.ordinals(), dense_ordinals.as_slice());
        prop_assert!(selection.ordinals().contains(&6));
        prop_assert!(!selection.ordinals().contains(&3));
        let mut original_check = selection.verify_originals(&session.recovery).unwrap();
        for (page, originals) in session.messages[3..8].chunks(page_size).enumerate() {
            original_check.push_page(3 + page * page_size, originals).unwrap();
        }
        let (sparse, ordinals) = original_check.finish().unwrap();
        prop_assert_eq!(&sparse.note, &dense.note);
        prop_assert_eq!(&ordinals, &dense_ordinals);

        let projected = sparse.project(
            session.id, &session.recovery, "system", "live", &[],
            sparse_sources(&session, &ordinals),
        );
        let full = FrozenProjectionInput::from_session(&session, "system", "live", &[]);
        prop_assert_eq!(projected.first_fresh_tool, full.first_fresh_tool);
        prop_assert_eq!(projected.messages, full.messages);
        prop_assert_eq!(projected.source_indices, full.source_indices);
    }
}

fn sparse_sources<'a>(
    session: &'a Session,
    ordinals: &'a [usize],
) -> impl Iterator<Item = (&'a crate::SourceEntry, &'a Message)> {
    ordinals.iter().map(|&index| {
        (&session.recovery.sources[index], &session.messages[index])
    })
}

#[test]
fn metadata_selects_with_covered_bodies_absent() {
    let mut session = session(1);
    crate::synchronize(&mut session).unwrap();
    let metadata: Vec<_> =
        session.messages.iter().map(|m| m.role.clone()).collect();
    session.messages.drain(3..6);
    session.messages.remove(4);
    let facts = metadata.iter().enumerate().map(|(ordinal, role)| {
        (
            ordinal,
            ProjectionMessageFacts {
                role,
                replay_domain: None,
                has_calls: matches!(ordinal, 0 | 2 | 9),
                run: None,
                result_call_id: None,
            },
        )
    });
    let selection = SummarizedProjection::select_structure(
        &session.summaries[0],
        metadata.len(),
        None,
        facts,
    )
    .unwrap()
    .unwrap();
    assert_eq!(selection.ordinals(), &[0, 1, 2, 6, 8, 9, 10]);
    assert_eq!(session.messages.len(), selection.ordinals().len());
    let verification = selection.verify_originals(&session.recovery).unwrap();
    assert!(matches!(
        verification.finish(),
        Err(Error::Recovery(crate::RecoveryError::MissingSource))
    ));
}

#[test]
fn structural_selection_cannot_bypass_digest_or_deletion() {
    let mut session = session(1);
    crate::synchronize(&mut session).unwrap();
    session.messages[3].content.push('!');
    assert!(SummarizedProjection::select(&session, None).is_none());
    let mut verification = structure(&session, None)
        .unwrap()
        .unwrap()
        .verify_originals(&session.recovery)
        .unwrap();
    verification.push_page(3, &session.messages[3..8]).unwrap();
    assert!(matches!(
        verification.finish(),
        Err(Error::Recovery(crate::RecoveryError::SourceChanged))
    ));

    session.summaries[0].source_digest = digest(&session.messages[3..8]);
    session
        .recovery
        .deleted_sources
        .push(session.recovery.sources[3].reference.message);
    assert!(SummarizedProjection::select(&session, None).is_none());
    let selection = structure(&session, None).unwrap().unwrap();
    assert!(matches!(
        selection.verify_originals(&session.recovery),
        Err(Error::Recovery(crate::RecoveryError::SourceDeleted))
    ));
}

#[test]
fn selected_tool_result_is_ambiguous_only_for_same_run_and_call() {
    let mut session = session(1);
    session.messages[4] = receipt("fresh", 1);
    session.messages[5] = receipt("fresh", 1);
    for (runs, ambiguous) in
        [([1, 1, 1], true), ([2, 2, 1], false), ([2, 1, 1], true)]
    {
        for (ordinal, run) in [4, 5, 10].into_iter().zip(runs) {
            session.messages[ordinal].run = Some(run);
        }
        session.summaries[0].source_digest = digest(&session.messages[3..8]);
        let (_, dense_ordinals) =
            SummarizedProjection::select(&session, None).unwrap();
        let sparse = structure(&session, None).unwrap().unwrap();
        assert_eq!(sparse.ordinals(), dense_ordinals.as_slice());
        assert_eq!(sparse.has_ambiguous_tool_annotations(), ambiguous);
    }
}

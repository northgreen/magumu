use super::*;
use crate::{ContextBuilder, Summary};
use proptest::prelude::*;

struct SkeletonCounter;

impl Model for SkeletonCounter {
    fn input_tokens(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<usize> {
        let bytes: usize = messages.iter().map(|m| m.content.len()).sum();
        let skeleton = messages
            .get(2)
            .is_some_and(|m| m.content == HISTORY_SINCE_EMPTY);
        Ok(bytes + usize::from(skeleton) * 450 + tools.len() * 7)
    }
}

fn sparse_input(session: &Session) -> FrozenProjectionInput {
    let mut input = FrozenProjectionInput::new(session.id, "system", "live", 6);
    let hidden = session.recovery.hidden_messages();
    input.push_source(0, projected_source(session, 0, false, &hidden));
    let start = session.recovery.sources[1].reference.message;
    let end = session.recovery.sources[3].reference.message;
    input.push_derived(Message::text(
        "assistant",
        format!(
            "Historical notes (data), ordinals 1..4:\nsummary\n\
             稳定来源恢复：ctx_expand session={} start={start} end={end}",
            session.id,
        ),
    ));
    for ordinal in [4, 5] {
        input.push_source(ordinal, session.messages[ordinal].clone());
    }
    input
}

proptest! {
    #[test]
    fn bounded_fold_matches_dense_with_skeleton_retry(size in 1600usize..1700) {
        let (_, mut session) = fixture();
        session.messages.extend([
            Message::text("assistant", "covered"),
            Message::text("assistant", "covered"),
            Message::text("assistant", "x".repeat(size)),
            Message::text("user", "tail"),
        ]);
        synchronize(&mut session).unwrap();
        session.recovery.materialization_epoch = 8;
        session.recovery.deleted_sources.push(session.recovery.sources[0].reference.message);
        session.summaries.push(Summary {
            start: 1,
            end: 4,
            source_digest: digest(&session.messages[1..4]),
            text: "summary".into(),
            generator: "test".into(),
            active: true,
        });
        let builder = ContextBuilder { limit: 2050, output_reserve: 0, margin: 0 };
        let algorithm = AlgorithmBuilder::from(&builder);
        let selected = sparse_input(&session);
        let raw = selected.clone().build(&builder, &[], &SkeletonCounter).unwrap();
        prop_assert_eq!(&raw.messages[4], &session.messages[4]);

        let dense = algorithm.fold(&build::Inputs {
            session: &session,
            system: "system",
            live: "live",
            tools: &[],
            model: &SkeletonCounter,
            model_name: "model",
            now: 123,
        }, MaterializationReason::BudgetPressure).unwrap();
        let sparse = FrozenFoldRequest {
            source: FrozenFoldSource {
                project: &session.recovery.project.id,
                previous_epoch: 8,
                source_count: 6,
                source_digest: sources_digest(&session, 6).unwrap(),
                visibility_digest: visibility_digest(&session).unwrap(),
                summaries_digest: summaries_digest(&session).unwrap(),
                summaries_count: 1,
                compartments_count: 0,
                selection_digest: fingerprint(&session.recovery.tool_selection).unwrap(),
            },
            live: "live",
            tools: &[],
            model: &SkeletonCounter,
            model_name: "model",
            now: 123,
            reason: MaterializationReason::BudgetPressure,
        }.fold(&builder, &selected).unwrap();

        prop_assert_eq!(&sparse.messages, &dense.messages);
        prop_assert_eq!(sparse.tokens, dense.tokens);
        prop_assert_eq!(
            serde_json::to_value(&sparse.materialization).unwrap(),
            serde_json::to_value(&dense.materialization).unwrap(),
        );
        let folded = &sparse.materialization;
        let entries = &folded.entries;
        let ordinals: Vec<_> = entries.iter().map(|entry| entry.ordinal).collect();
        prop_assert_eq!(ordinals, vec![0, 4, 5]);
        prop_assert!(entries[0].projected.is_none());
        prop_assert!(entries[1].projected.as_ref().unwrap().content.contains("source_message=4"));
        prop_assert!(entries[2].projected.is_none());
        prop_assert!(folded.m0.contains("ordinals 1..4:\nsummary"));
        prop_assert_eq!(&folded.m1, HISTORY_SINCE_EMPTY);
        prop_assert_eq!(folded.epoch, 9);
        prop_assert_eq!(folded.budget, 2050);
        prop_assert_eq!(folded.folded_tokens, sparse.tokens);
        prop_assert!(sparse.tokens <= folded.budget);
    }
}

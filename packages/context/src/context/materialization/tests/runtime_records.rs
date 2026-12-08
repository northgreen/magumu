//! 2026-12-07 运行状态移尾事故的实际材料化回归。
use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn three_runs_preserve_sent_prefix_and_retry_identity(
        runs in prop::collection::vec(
            ("[a-z]{1,24}", "[a-z]{1,64}"), 3,
        ),
    ) {
        let (builder, mut session) = fixture();
        let mut previous = Vec::new();
        for (index, (state, text)) in runs.into_iter().enumerate() {
            session.messages.push(Message::text("user", &text));
            synchronize(&mut session).unwrap();
            let live = format!("Run {index}: {state}");
            let next = prepare(&builder, &session, &live);
            prop_assert_eq!(
                &next.messages[..previous.len()], previous.as_slice(),
            );
            let retry = prepare(&builder, &session, &live);
            prop_assert_eq!(&retry.messages, &next.messages);
            let sent = commit(&mut session, next);
            let mut call = Message::text("assistant", "");
            let id = format!("read-{index}");
            call.calls.push(crate::ToolCall {
                id: id.clone(),
                name: "fs.read".into(),
                arguments: serde_json::json!({"path": text}),
            });
            let mut result = Message::text("tool", state);
            result.call_id = Some(id);
            session.messages.extend([call, result]);
            synchronize(&mut session).unwrap();
            let followup = prepare(&builder, &session, &live);
            prop_assert_eq!(
                &followup.messages[..sent.len()], sent.as_slice(),
            );
            prop_assert_eq!(followup.materialization.runtime.len(), index + 1);
            let position = followup.materialization.runtime_position().unwrap();
            prop_assert_eq!(
                &followup.messages[position], &runtime_context_message(&live),
            );
            previous = commit(&mut session, followup);
            // 重启恢复继续使用已持久化记录及其位置。
            session = serde_json::from_slice(
                &serde_json::to_vec(&session).unwrap(),
            ).unwrap();
        }
    }

    #[test]
    fn inspection_and_generation_share_records_and_budget(
        state in "[a-z]{1,24}",
        tail in "[a-z]{1,64}",
        draft in "[a-z]{1,64}",
    ) {
        let (algorithm, mut session) = fixture();
        let initial = prepare(&algorithm, &session, &state);
        commit(&mut session, initial);
        session.messages.push(Message::text("user", tail));
        synchronize(&mut session).unwrap();
        let builder = crate::ContextBuilder {
            limit: algorithm.limit,
            output_reserve: algorithm.output_reserve,
            margin: algorithm.margin,
        };
        let system = PromptInstructions::interactive("可信规则");
        let protection = ProjectionProtection::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build().unwrap();
        let inspected = runtime.block_on(crate::inspection::inspect_copy(
            crate::inspection::InspectionInput {
                session: &session,
                builder: &builder,
                system: &system,
                live: &state,
                tools: &[],
                model: "test",
                deleted_sources: &[],
                durable_messages: session.messages.len(),
                protection: &protection,
                run: None,
                draft: Some(draft.clone()),
            },
            &crate::test_support::CountingModel,
        )).unwrap();
        let mut sending = session.clone();
        sending.messages.push(Message::text("user", &draft));
        synchronize(&mut sending).unwrap();
        let sent = prepare(&algorithm, &sending, &state);
        let preview = inspected.candidate.unwrap().projection;
        prop_assert_eq!(&preview.messages, &sent.messages);
        prop_assert_eq!(preview.tokens, sent.tokens);
        prop_assert_eq!(
            inspected.layout.runtime, sent.materialization.runtime_position(),
        );
        let position = inspected.layout.draft.unwrap();
        prop_assert_eq!(&preview.messages[position].content, &draft);
        prop_assert_eq!(session.recovery.materialized.unwrap().runtime.len(), 1);
    }
}

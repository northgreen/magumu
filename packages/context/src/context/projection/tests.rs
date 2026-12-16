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

use super::*;
use crate::calculation::Sample;
use crate::settings::descriptor;
use crate::transport::token_estimate::MAX_ANCHOR_ITEMS;
use composition_compat::Data;
use magumu_agent::content::{Call, ContentBlock, ToolOutput, ToolReply};
use magumu_agent::execution::InvocationId;
use magumu_agent::model::{Thinking, ToolDefinition};
use proptest::prelude::*;
use serde_json::json;

fn factory(adapter: &str) -> (Factory, String) {
    let provider: crate::ProviderSettings = serde_json::from_value(json!({
        "name": "local", "adapter": adapter,
        "endpoint": "http://127.0.0.1:1",
        "models": [{"name": "test", "model": "test", "context_length": 8192,
                    "input_modalities": ["text", "image"]}]
    }))
    .unwrap();
    let model = provider.model_id(&provider.models[0]);
    (Factory::new(vec![provider], None).unwrap(), model)
}

fn header() -> Request {
    Request {
        id: "count".into(),
        messages: vec![],
        thinking: Thinking::Adaptive,
        output_limit: None,
        cache_key: None,
        tools: vec![ToolDefinition {
            name: "echo".into(),
            description: "Echo".into(),
            input_schema: Data::from_json(json!({"type":"object"})).unwrap(),
        }],
    }
}

fn message(role: &str, text: &str) -> Message {
    Message {
        role: role.into(),
        text: text.into(),
        ..Message::assistant()
    }
}

fn tool_call(id: &str) -> Call {
    Call {
        id: InvocationId(id.into()),
        tool: "echo".into(),
        arguments: Data::from_json(json!({})).unwrap(),
    }
}

fn tool_message(id: &str, content: Vec<ContentBlock>) -> Message {
    let mut reply = message("tool", "");
    reply.replies.push(ToolReply {
        invocation: InvocationId(id.into()),
        output: Ok(ToolOutput {
            value: Data::from_json(json!("result")).unwrap(),
            content,
        }),
    });
    reply
}

fn mixed_messages(text: &str) -> Vec<Message> {
    let mut assistant = message("assistant", "");
    assistant.calls = ["a", "b"].into_iter().map(tool_call).collect();
    let image = ContentBlock::Image(crate::ImageRef {
        digest: "a".repeat(64),
        mime: "image/png".into(),
        width: 513,
        height: 512,
        bytes: 1,
        source: "test".into(),
    });
    vec![
        message("system", "rules"),
        message("user", text),
        assistant,
        tool_message("a", vec![image]),
        tool_message("b", vec![ContentBlock::Text(text.into())]),
        message("user", "next"),
    ]
}

fn partition<'a>(
    factory: &'a Factory,
    model: &str,
    header: &Request,
    messages: &[Message],
    boundaries: [bool; 7],
) -> PagedCount<'a> {
    let mut count = factory.begin_paged_count(model, header).unwrap();
    let mut start = 0;
    for end in (0..messages.len())
        .filter(|&i| boundaries[i])
        .chain([messages.len()])
    {
        let page = messages[start..end].to_vec();
        count.push(&page).unwrap();
        start = end;
    }
    count
}

proptest! {
    #[test]
    fn paged_count_matches_full_projection_and_final_calibration(
        text in ".{0,32}", boundaries in any::<[bool; 7]>(),
    ) {
        for adapter in [descriptor::OPENAI, descriptor::RESPONSES] {
            let (factory, model) = factory(adapter);
            let header = header();
            let request = Request { messages: mixed_messages(&text), ..header.clone() };
            let entry = &factory.0.entries[&model];
            let snapshot = entry.count(&entry.input(&request).unwrap()).unwrap();
            let begin = || partition(&factory, &model, &header, &request.messages, boundaries);
            prop_assert!(begin().snapshot().unwrap() == snapshot);
            let pending = begin();
            let actual = snapshot.base() + 17;
            let mut sample = Sample::default();
            sample.usage(actual as u64);
            sample.finish(true);
            entry.calibration.lock().unwrap().observe(snapshot, sample);
            prop_assert_eq!(pending.finish().unwrap(), actual as u64);
            prop_assert_eq!(factory.estimate(model, request).unwrap().unwrap(), actual as u64);
        }
    }
}

#[test]
fn extended_paged_input_keeps_usable_anchor_prefix_and_full_cost() {
    let (factory, model) = factory(descriptor::OPENAI);
    let header = header();
    let entry = &factory.0.entries[&model];
    let item = message("user", "abcd");
    let mut request = Request {
        messages: vec![item.clone(); MAX_ANCHOR_ITEMS],
        ..header.clone()
    };
    let anchor = entry.count(&entry.input(&request).unwrap()).unwrap();
    let mut sample = Sample::default();
    sample.usage((anchor.base() * 2) as u64);
    sample.finish(true);
    entry.calibration.lock().unwrap().observe(anchor, sample);
    let mut paged = factory.begin_paged_count(&model, &header).unwrap();
    let page = vec![item.clone(); 32];
    for _ in 0..MAX_ANCHOR_ITEMS / page.len() {
        paged.push(&page).unwrap();
    }
    paged.push(std::slice::from_ref(&item)).unwrap();
    request.messages.push(item);
    let expected = entry.count(&entry.input(&request).unwrap()).unwrap();
    let snapshot = paged.snapshot().unwrap();
    assert!(snapshot == expected);
    assert_eq!(snapshot.items.len(), MAX_ANCHOR_ITEMS + 1);
    assert_eq!(entry.estimate_count(&snapshot), 2 * snapshot.base() as u64);
}

#[test]
fn late_projection_failure_precedes_an_earlier_encoder_error() {
    let (factory, model) = factory(descriptor::OPENAI);
    let header = header();
    let mut invalid_attachment = message("assistant", "");
    invalid_attachment
        .content
        .push(ContentBlock::Text("wrong role".into()));
    let mut invalid_block = message("user", "");
    invalid_block
        .content
        .push(ContentBlock::Reasoning("unsupported".into()));
    let entry = &factory.0.entries[&model];
    let mut paged = factory.begin_paged_count(&model, &header).unwrap();
    let mut encoder_only = factory.begin_paged_count(&model, &header).unwrap();
    encoder_only
        .push(std::slice::from_ref(&invalid_attachment))
        .unwrap();
    assert!(matches!(encoder_only.finish(), Err(Error::Protocol(_))));
    paged
        .push(std::slice::from_ref(&invalid_attachment))
        .unwrap();
    let error = paged
        .push(std::slice::from_ref(&invalid_block))
        .unwrap_err();
    let request = Request {
        messages: vec![invalid_attachment, invalid_block],
        ..header
    };
    assert_eq!(Some(error.clone()), entry.estimate(&request).err());
    assert_eq!(Some(error), paged.finish().err());
}

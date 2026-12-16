use super::*;
use crate::calculation::{Calibration, Sample};
use crate::projection::{FunctionCall, Part, TokenInput, Transport};
use crate::transport::ReplayState;
use proptest::prelude::*;
use serde_json::json;

fn model(images: bool) -> HttpModel {
    HttpModel::new(&crate::HttpModelSettings {
        name: "local".into(),
        model: "test".into(),
        endpoint: "http://127.0.0.1:1".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap()
    .with_image_input(images)
}

fn image() -> Part {
    Part::Image {
        image: crate::ImageRef {
            digest: "a".repeat(64),
            mime: "image/png".into(),
            width: 513,
            height: 512,
            bytes: 1,
            source: "test".into(),
        },
    }
}

fn tool(id: usize, blocks: Vec<Part>) -> InputMessage {
    let mut message = InputMessage::text("tool", "result");
    message.call_id = Some(id.to_string());
    message.blocks = blocks;
    message
}

fn replay(model: &ResponsesModel) -> InputMessage {
    let mut message = InputMessage::text("assistant", "projected");
    message.replay = Some(ReplayState {
        domain: model.domain(),
        summary: vec![],
        items: vec![
            json!({"type": "reasoning", "encrypted_content": "opaque"}),
            json!({"type": "message", "role": "assistant", "content": [
                {"type": "output_text", "text": "original"}
            ]}),
            json!({"type": "function_call", "call_id": "1", "name": "echo"}),
        ],
    });
    message
}

fn one_shot(
    encoder: Encoder<'_>,
    messages: &[InputMessage],
    tools: &[Function],
    complete: bool,
) -> Result<Input> {
    encoder.http().check_images(messages)?;
    let mut items = Vec::new();
    match encoder {
        Encoder::Chat(model) => {
            let mut deferred = Vec::new();
            for message in messages {
                if message.role != "tool" {
                    items.append(&mut deferred);
                }
                let (item, visual) = model.chat_item(message, false)?;
                items.push(item);
                deferred.extend(visual);
            }
            items.append(&mut deferred);
        }
        Encoder::Responses(model) => {
            for message in messages {
                model.message(message, &mut items, false)?;
            }
        }
    }
    let mut encoded =
        EncodedAccumulator::new(token_estimate::tool_values(tools));
    encoded.extend(&items);
    Ok(encoded.finish(attachments::image_tokens(messages), complete))
}

fn compare(expected: Result<Input>, actual: Result<Input>) {
    match (expected, actual) {
        (Ok(expected), Ok(actual)) => {
            assert_eq!(expected.base, actual.base);
            assert_eq!(expected.items, actual.items);
            assert_eq!(expected.domain, actual.domain);
            assert_eq!(expected.complete, actual.complete);
            assert_eq!(expected.images, actual.images);
            let mut calibration = Calibration::default();
            let mut sample = Sample::default();
            sample.usage((expected.base + 17) as u64);
            sample.finish(true);
            calibration.observe(expected.clone(), sample);
            assert_eq!(
                calibration.estimate(&expected),
                calibration.estimate(&actual)
            );
        }
        (
            Err(Error::InvalidArguments(expected)),
            Err(Error::InvalidArguments(actual)),
        )
        | (Err(Error::Protocol(expected)), Err(Error::Protocol(actual))) => {
            assert_eq!(expected, actual);
        }
        (expected, actual) => panic!(
            "outcome mismatch: expected {:?}, got {:?}",
            expected.err(),
            actual.err()
        ),
    }
}

fn check_partitions(
    encoder: Encoder<'_>,
    messages: &[InputMessage],
    tools: &[Function],
    complete: bool,
    cuts: &[usize],
) {
    let expected = one_shot(encoder, messages, tools, complete);
    let mut counter = BatchCounter::new(encoder, tools, complete);
    let mut start = 0;
    for end in cuts.iter().copied().chain([messages.len()]) {
        counter.push(&messages[start..end]);
        start = end;
    }
    compare(expected, counter.finish());
}

proptest! {
    #[test]
    fn mixed_borrowed_batches_match_materialized_count(
        text in ".{0,32}",
        boundaries in any::<[bool; 9]>(),
        complete in any::<bool>(),
    ) {
        let chat = model(true);
        let responses = ResponsesModel(chat.clone());
        let tools = [Function {
            name: "echo".into(), description: text.clone(),
            input: json!({"type": "object"}),
        }];
        let mut assistant = InputMessage::text("assistant", "");
        assistant.calls.push(FunctionCall {
            id: "0".into(), name: "echo".into(), arguments: json!({"text": text}),
        });
        let mut messages = [
            InputMessage::text("system", &text),
            assistant,
            tool(0, vec![image()]),
            tool(1, vec![Part::Text { text: text.clone() }]),
            tool(2, vec![]),
            InputMessage::text("developer", "边界"),
            InputMessage::text("user", &text),
            tool(3, vec![image()]),
        ];
        let cuts: Vec<_> = boundaries.iter().enumerate()
            .filter_map(|(index, split)| split.then_some(index)).collect();
        check_partitions(Encoder::Chat(&chat), &messages, &tools, complete, &cuts);
        let request = |messages: &[InputMessage]| TokenInput::Request {
            messages: messages.to_vec(), tools: tools.to_vec(),
        };
        compare(
            one_shot(Encoder::Chat(&chat), &messages, &tools, true),
            chat.token_input(&request(&messages)),
        );
        messages[1] = replay(&responses);
        check_partitions(
            Encoder::Responses(&responses), &messages, &tools, complete, &cuts,
        );
        compare(
            one_shot(Encoder::Responses(&responses), &messages, &tools, true),
            responses.token_input(&request(&messages)),
        );
    }
}

#[test]
fn request_wide_image_errors_precede_encoding_errors() {
    for supports_images in [false, true] {
        let chat = model(supports_images);
        let responses = ResponsesModel(chat.clone());
        let mut foreign = replay(&responses);
        foreign.replay.as_mut().unwrap().domain = "foreign".into();
        let messages: Vec<_> = std::iter::once(foreign)
            .chain(
                (0..=attachments::MAX_IMAGES).map(|id| tool(id, vec![image()])),
            )
            .collect();
        for encoder in [Encoder::Chat(&chat), Encoder::Responses(&responses)] {
            for len in [1, 2, attachments::MAX_IMAGES + 1, messages.len()] {
                let cuts: Vec<_> = (0..=len).collect();
                check_partitions(encoder, &messages[..len], &[], true, &cuts);
            }
        }
    }
}

#[test]
fn image_quota_spans_short_lived_batches() {
    let chat = model(true);
    let responses = ResponsesModel(chat.clone());
    let limit = attachments::MAX_IMAGES;
    for encoder in [Encoder::Chat(&chat), Encoder::Responses(&responses)] {
        for count in [limit, limit + 1] {
            let mut counter = BatchCounter::new(encoder, &[], true);
            for id in 0..count {
                counter.push(&[tool(id, vec![image()])]);
            }
            let result = counter.finish();
            if count == limit {
                assert!(result.unwrap().images);
            } else {
                assert!(matches!(result, Err(Error::InvalidArguments(_))));
            }
        }
    }
}

#[test]
fn deferred_text_only_tool_run_keeps_full_cost_past_anchor_cap() {
    let chat = model(true);
    let cap = token_estimate::MAX_ANCHOR_ITEMS;
    let encoder = Encoder::Chat(&chat);
    for len in [cap / 2, cap / 2 + 1, cap + 1] {
        let mut messages: Vec<_> = (0..len)
            .map(|id| {
                tool(
                    id,
                    vec![Part::Text {
                        text: id.to_string(),
                    }],
                )
            })
            .collect();
        check_partitions(encoder, &messages, &[], true, &[0, len / 2, len]);
        messages.push(InputMessage::text("system", "after tool run"));
        check_partitions(encoder, &messages, &[], true, &[len / 2, len]);
    }
}

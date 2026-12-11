//! Regression coverage across legacy DTOs and the real HTTP model edge.
use super::*;
use crate::test_tool_provider as tool_provider;
use crate::*;
use composition_compat::{ComponentValue, Data};
use magumu_agent::{content as c, model as m};
use proptest::prelude::*;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn request(messages: Vec<Message>) -> ModelRequest {
    ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages,
        tools: vec![],
        output_limit: Some(128),
    }
}
proptest! {
    #[test]
    fn retry_settings_bridge_preserves_rule_tristate_and_wire(
        maximum in 1u64..=u64::MAX,
    ) {
        for limit in [None, Some(maximum)] {
            for override_limit in [None, Some(None), Some(Some(maximum))] {
                let mut rule = json!({"id": "override", "http_status": [503]});
                if let Some(value) = override_limit {
                    rule["max_attempts"] = json!(value);
                }
                let old: RetryPolicy = serde_json::from_value(json!({
                    "max_attempts": limit,
                    "rules": [rule],
                })).unwrap();
                let neutral: magumu_model::RetryPolicy = old.into();
                prop_assert_eq!(neutral.max_attempts, limit);
                prop_assert_eq!(neutral.rules[0].max_attempts, override_limit);
                let old: RetryPolicy = neutral.into();
                let wire = old.into_value().unwrap();
                let restored = RetryPolicy::from_value(wire).unwrap();
                prop_assert_eq!(restored.max_attempts, limit);
                prop_assert_eq!(restored.rules[0].max_attempts, override_limit);
                let json = serde_json::to_value(&restored).unwrap();
                prop_assert_eq!(
                    json["rules"][0].get("max_attempts").is_some(),
                    override_limit.is_some(),
                );
                let decoded: RetryPolicy = serde_json::from_value(json)
                    .unwrap();
                prop_assert_eq!(decoded.max_attempts, limit);
                prop_assert_eq!(decoded.rules[0].max_attempts, override_limit);
            }
        }
    }

    #[test]
    fn tool_reply_text_is_counted_once_without_json_quoting(
        text in "[a-z]{1,100}", id in "[a-z]{1,20}",
    ) {
        let mut reply = Message::text("tool", &text);
        reply.call_id = Some(id.clone());
        let core = dto::request(&request(vec![reply.clone()])).unwrap();
        prop_assert!(core.messages[0].text.is_empty());
        prop_assert!(core.messages[0].content.is_empty());
        prop_assert_eq!(core.messages[0].replies.len(), 1);
        prop_assert_eq!(&core.messages[0].replies[0].output.as_ref()
            .unwrap().value, &Data::String(text.clone()));
        let snapshot = magumu_model::calculation::input(
            magumu_model::service::CountingInput::Request(core),
        ).unwrap();
        // One message structure, raw ASCII body, and the call identity.
        let expected = (108 + 9 * (text.len() + id.len())).div_ceil(36);
        prop_assert_eq!(snapshot.base(), expected);
        let legacy = token_estimate::Input::portable(&TokenInput::Request {
            messages: vec![reply], tools: vec![],
        }).unwrap();
        prop_assert_eq!(legacy.base, expected);
    }
}

#[test]
fn replay_roundtrip_retains_domain_items_and_summary() {
    let replay = ModelReplay {
        domain: "regression-domain".into(),
        items: vec![json!({"type":"reasoning", "id":"opaque"})],
        summary: vec!["摘要".into()],
    };
    let mut message = Message::text("assistant", "正文");
    message.replay = Some(replay.clone());
    let core = dto::request(&request(vec![message])).unwrap();
    let state = core.messages[0].replay.as_ref().unwrap();
    let body = state.value.clone().into_json().unwrap();
    assert_eq!(body["domain"], replay.domain);
    assert_eq!(body["items"], json!(replay.items));
    assert_eq!(body["summary"], json!(replay.summary));
    let event = dto::event(m::ModelEvent::Replay(state.clone())).unwrap();
    let ModelEvent::Replay(restored) = event else {
        panic!("replay")
    };
    assert_eq!(restored, replay);
    let neutral = dto::neutral_event(
        ModelEvent::Replay(replay),
        &std::cell::Cell::new(false),
    )
    .unwrap();
    let m::ModelEvent::Replay(mut neutral) = neutral else {
        panic!("replay")
    };
    neutral.domain = "other-domain".into();
    assert!(matches!(
        dto::event(m::ModelEvent::Replay(neutral)),
        Err(Error::Protocol(_))
    ));
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut block = [0; 8192];
    loop {
        let n = socket.read(&mut block).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&block[..n]);
        assert!(bytes.len() < 1_048_576);
        let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") else {
            continue;
        };
        let length = String::from_utf8_lossy(&bytes[..end])
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|n| n.trim().parse::<usize>().ok())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}

#[tokio::test]
async fn legacy_request_reaches_http_with_one_raw_reply_image_and_replay() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let store = AttachmentStore::new(root.path().join("attachments"));
        let app = Application::new();
        app.start().await.unwrap();
        components::model_budget::install(&app, Some(1)).await.unwrap();
        tool_provider::install(&app, root.path()).await;
        store.attach(&app).unwrap();
        let image = image::RgbaImage::new(4, 3);
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let bytes = bytes.into_inner();
        let image = store.import(&bytes, "regression".into()).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await.unwrap();
        let endpoint = format!("http://{}/v1/responses",
            listener.local_addr().unwrap());
        components::adapter::install_builtin_with_attachments(
            &app, store,
        ).await.unwrap();
        let provider = serde_json::from_value(json!({
            "name":"local", "adapter":"openai-responses",
            "endpoint":endpoint, "models":[{
                "name":"vision", "model":"remote", "context_length":64000,
                "max_output_tokens":128, "input_modalities":["text","image"]
            }]
        })).unwrap();
        let models = components::providers::install(&app, &[provider])
            .await.unwrap();
        let mut assistant = Message::text("assistant", "保留正文");
        assistant.replay = Some(ModelReplay {
            domain: replay_domain("openai-responses", "local", &endpoint,
                "remote"),
            items: vec![json!({"type":"reasoning", "id":"opaque",
                "encrypted_content":"retained"})],
            summary: vec!["保留摘要".into()],
        });
        let mut reply = Message::text("tool", "{\"正文\":\"汉字\\n🙂\"}");
        reply.call_id = Some("read-id".into());
        reply.blocks.push(ContentBlock::Image { image });
        let request = request(vec![assistant, reply]);
        let core = dto::request(&request).unwrap();
        assert_eq!(core.messages[1].replies.len(), 1);
        assert!(matches!(core.messages[1].replies[0].output.as_ref()
            .unwrap().content[0], c::ContentBlock::Image(_)));
        let portable = magumu_model::calculation::input(
            magumu_model::service::CountingInput::Request(core),
        ).unwrap();
        let local = ScriptedModel(Default::default());
        assert_eq!(local.input_tokens(&request.messages, &[]).unwrap(),
            portable.base());
        let counting = TokenInput::Request {
            messages: request.messages.clone(), tools: vec![],
        };
        // This fixture has identical portable and Responses structure costs.
        // The real managed counter must preserve the exact frozen input.
        assert_eq!(models["local/vision"].estimate(counting.clone())
            .await.unwrap(), portable.base());
        let expected = request.messages[1].content.clone();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let body = read_request(&mut socket).await;
            let items = body["input"].as_array().unwrap();
            assert_eq!(items.iter().filter(|i|
                i["type"] == "function_call_output").count(), 1);
            assert!(items.iter().all(|i| i["role"] != "tool"));
            assert!(items.iter().any(|i| i["encrypted_content"] == "retained"));
            let reply = items.iter().find(|i|
                i["type"] == "function_call_output").unwrap();
            assert_eq!(reply["call_id"], "read-id");
            let output = reply["output"].as_array().unwrap();
            assert!(output.iter().any(|p| p["text"] == expected));
            let part = output.iter().find(|p|
                p["type"] == "input_image").unwrap();
            use base64::Engine;
            let encoded = part["image_url"].as_str().unwrap()
                .strip_prefix("data:image/png;base64,").unwrap();
            assert_eq!(base64::engine::general_purpose::STANDARD
                .decode(encoded).unwrap(), bytes);
            let event = json!({"type":"response.completed", "response":{
                "status":"completed", "output":[],
                "usage":{"input_tokens":123,"output_tokens":0}}});
            let body = format!("data: {event}\r\n\r\n");
            let header = format!(concat!("HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\nContent-Length: {}\r\n",
                "Connection: close\r\n\r\n"), body.len());
            socket.write_all(header.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
        });
        let (sender, mut events) = tokio::sync::mpsc::channel(32);
        tokio::time::timeout(std::time::Duration::from_secs(5),
            models["local/vision"].generate(request, sender,
                tokio_util::sync::CancellationToken::new()),
        ).await.unwrap().unwrap();
        let mut usage = None;
        while let Some(event) = events.recv().await {
            if let ModelEvent::UsageDetails(value) = event {
                usage = Some(value.input);
            }
        }
        assert_eq!(usage, Some(123));
        assert_eq!(models["local/vision"].estimate(counting)
            .await.unwrap(), 123);
        server.await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
    }).await;
}
use serde_json::json;

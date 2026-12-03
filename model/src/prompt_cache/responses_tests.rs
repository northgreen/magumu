use super::*;
use composition_config::Definition;

fn explicit() -> PromptCacheConfig {
    PromptCacheConfig::from_options(
        &json!({"prompt_cache":{"retention":"short","responses":{
            "mode":"explicit", "ttl":"12h", "policy":"stable_prefix"
        }}}),
    )
    .unwrap()
}

#[test]
fn responses_cache_generated_prefixes_preserve_messages_and_tools() {
    for length in 1..8 {
        for role in ["system", "developer"] {
            let mut input = (0..length)
                .map(|index| {
                    json!({
                        "type":"message", "role":role, "content":[
                            {"type":"input_text",
                                "text":format!("rules-{index}")},
                            {"type":"input_image",
                                "image_url":"data:image/png;base64,AA=="}
                        ]
                    })
                })
                .collect::<Vec<_>>();
            input.extend([
                json!({"type":"reasoning","encrypted_content":"opaque"}),
                json!({"role":"user",
                    "content":[{"type":"input_text",
                    "text":"question"}]}),
                json!({"type":"function_call",
                    "name":"read",
                    "arguments":"{}",
                    "call_id":"c"}),
                json!({"type":"function_call_output",
                    "call_id":"c",
                    "output":"result"}),
                json!({"role":"developer",
                    "content":[{"type":"input_text",
                    "text":"late"}]}),
            ]);
            let mut body = json!({"model":"opt-in-model",
                "input":input,
                "tools":[{"type":"function",
                "name":"read"}]});
            let original = body.clone();
            explicit()
                .apply(&mut body, "http://localhost/responses", "p", None)
                .unwrap();
            assert_eq!(
                body["prompt_cache_options"],
                json!({"mode":"explicit","ttl":"12h"})
            );
            assert_eq!(
                body["input"][length - 1]["content"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("prompt_cache_breakpoint"),
                Some(json!({"mode":"explicit"}))
            );
            body.as_object_mut().unwrap().remove("prompt_cache_options");
            assert_eq!(body, original);
        }
    }
}

#[test]
fn responses_cache_missing_prefix_and_chat_fail_before_mutation() {
    for input in [
        json!([]),
        json!([{"role":"user",
            "content":[{"type":"input_text",
            "text":"question"}]}]),
        json!([{"role":"system",
            "content":[{"type":"input_image",
            "image_url":"image"}]}]),
        json!([{"type":"reasoning",
            "role":"system",
            "content":[{"type":"input_text",
            "text":"opaque"}]}]),
        json!([{"role":"developer",
            "content":[{"type":"input_text",
            "text":""}]}]),
    ] {
        let mut body = json!({"input":input});
        let original = body.clone();
        assert!(matches!(
            explicit().apply(
                &mut body,
                "http://localhost/responses",
                "p",
                None
            ),
            Err(Error::Configuration(_))
        ));
        assert_eq!(body, original);
    }
    for mut body in [json!({"messages":[]}), json!({"input":"text"})] {
        let original = body.clone();
        assert!(matches!(
            explicit().apply(&mut body, "http://localhost/chat", "p", None),
            Err(Error::Configuration(_))
        ));
        assert_eq!(body, original);
    }
}

#[test]
fn responses_cache_implicit_and_absent_keep_existing_request_semantics() {
    let defaults = PromptCacheConfig::from_options(&json!({})).unwrap();
    assert!(defaults.responses.is_none());
    for ttl in ["30m", "12h"] {
        let config = PromptCacheConfig::from_options(
            &json!({"prompt_cache":{"retention":"short",
                "responses":{"ttl":ttl}}}),
        )
        .unwrap();
        let mut body = json!({"input":[]});
        config
            .apply(&mut body, "http://localhost/responses", "p", None)
            .unwrap();
        assert_eq!(
            body,
            json!({"input":[],
                "prompt_cache_options":{"mode":"implicit",
                "ttl":ttl}})
        );
    }
    let mut body = json!({"input":[]});
    defaults
        .apply(&mut body, "http://localhost/responses", "p", None)
        .unwrap();
    assert_eq!(body, json!({"input":[]}));
}

#[test]
fn responses_cache_schema_and_parser_reject_invalid_configuration() {
    let schema = Definition::typed::<PromptCacheConfig>("cache")
        .unwrap()
        .compile()
        .unwrap();
    for responses in [
        Value::Null,
        json!({"mode":null}),
        json!({"ttl":null}),
        json!({"policy":null}),
        json!({"mode":"auto"}),
        json!({"ttl":"24h"}),
        json!({"policy":"last_message"}),
        json!({"unknown":true}),
        json!({"mode":"explicit"}),
        json!({"policy":"stable_prefix"}),
        json!({"mode":"implicit","policy":"stable_prefix"}),
    ] {
        let value = json!({"responses":responses});
        assert!(schema.validate(&value).is_err(), "{value}");
        assert!(
            PromptCacheConfig::from_options(&json!({"prompt_cache":value}))
                .is_err()
        );
    }
    for conflict in [
        json!({"retention":"none"}),
        json!({"retention":"long"}),
        json!({"anthropic_control":true}),
    ] {
        let mut value = conflict;
        value["responses"] = json!({});
        assert!(schema.validate(&value).is_err(), "{value}");
        assert!(
            PromptCacheConfig::from_options(&json!({"prompt_cache":value}))
                .is_err()
        );
    }
    for mode in ["implicit", "explicit"] {
        for ttl in ["30m", "12h"] {
            let value = json!({"retention":"short",
                "routing_headers":true,
                "responses":{
                "mode":mode,
                    "ttl":ttl,
                    "policy": if mode == "explicit" {
                        "stable_prefix"
                    } else { "none" }
            }});
            schema.validate(&value).unwrap();
            let config =
                PromptCacheConfig::from_options(&json!({"prompt_cache":value}))
                    .unwrap();
            assert!(config.routing_headers);
            assert!(matches!(
                config.validate_responses(false),
                Err(Error::Configuration(_))
            ));
        }
    }
}

#[test]
fn responses_cache_parsed_document_rejects_duplicate_fields() {
    for text in [
        r#"{"responses":{"mode":"implicit","mode":"explicit"}}"#,
        r#"{"responses":{"ttl":"30m","ttl":"12h"}}"#,
        r#"{"responses":{},"responses":{}}"#,
    ] {
        assert!(composition_config::ParsedDocument::parse(text).is_err());
    }
}

#[test]
fn responses_cache_adapter_validation_runs_before_open() {
    use crate::settings::descriptor as adapter;
    for api in [adapter::OPENAI, adapter::RESPONSES] {
        let descriptor = if api == adapter::RESPONSES {
            adapter::responses_descriptor()
        } else {
            adapter::openai_descriptor()
        };
        let mut provider: crate::ProviderSettings =
            serde_json::from_value(json!({
                "name":"local", "adapter":api, "endpoint":"http://localhost/v1",
                "options":{"prompt_cache":{"retention":"short",
                    "routing_headers":true,
                    "responses":{
                    "mode":"explicit","ttl":"12h","policy":"stable_prefix"
                }}}
            }))
            .unwrap();
        let schema_result =
            Definition::new("adapter.options", descriptor.options.clone())
                .unwrap()
                .compile()
                .unwrap()
                .validate(&provider.options);
        assert_eq!(schema_result.is_ok(), api == adapter::RESPONSES);
        if api == adapter::RESPONSES {
            adapter::validate(&descriptor, &provider).unwrap();
        } else {
            assert!(matches!(
                adapter::validate(&descriptor, &provider),
                Err(Error::Configuration(_))
            ));
        }
        for field in ["mode", "ttl", "policy", "extra"] {
            let original = provider.options.clone();
            provider.options["prompt_cache"]["responses"][field] = Value::Null;
            assert!(matches!(
                adapter::validate(&descriptor, &provider),
                Err(Error::Configuration(_))
            ));
            provider.options = original;
        }
        provider.options["prompt_cache"]["retention"] = json!("long");
        assert!(matches!(
            adapter::validate(&descriptor, &provider),
            Err(Error::Configuration(_))
        ));
    }
}

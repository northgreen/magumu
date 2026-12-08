use super::*;
use composition_config::Definition;

fn explicit() -> PromptCacheConfig {
    PromptCacheConfig::from_options(&json!({"prompt_cache":{
        "capability":"responses", "responses":{
            "mode":"explicit", "ttl":"12h", "policy":"stable_prefix"
        }
    }}))
    .unwrap()
}

#[test]
fn responses_cache_generated_prefixes_preserve_messages_and_tools() {
    for length in 1..8 {
        for role in ["system", "developer"] {
            let mut input = (0..length)
                .map(|index| json!({
                    "type":"message", "role":role, "content":[
                        {"type":"input_text","text":format!("rules-{index}")},
                        {"type":"input_image","image_url":"image"}
                    ]
                }))
                .collect::<Vec<_>>();
            input.extend([
                json!({"type":"reasoning","encrypted_content":"opaque"}),
                json!({"role":"user","content":[
                    {"type":"input_text","text":"question"}]}),
                json!({"type":"function_call","name":"read",
                    "arguments":"{}","call_id":"c"}),
                json!({"type":"function_call_output",
                    "call_id":"c","output":"result"}),
                json!({"role":"developer","content":[
                    {"type":"input_text","text":"late"}]}),
            ]);
            let mut body = json!({"model":"opt-in-model", "input":input,
                "tools":[{"type":"function","name":"read"}]});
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
            body.as_object_mut().unwrap().remove("stream_options");
            assert_eq!(body, original);
        }
    }
}

#[test]
fn responses_cache_missing_prefix_and_chat_fail_before_mutation() {
    for input in [
        json!([]),
        json!([{"role":"user","content":[
            {"type":"input_text","text":"question"}]}]),
        json!([{"role":"system","content":[
            {"type":"input_image","image_url":"image"}]}]),
        json!([{"type":"reasoning","role":"system","content":[
            {"type":"input_text","text":"opaque"}]}]),
        json!([{"role":"developer","content":[
            {"type":"input_text","text":""}]}]),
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
fn responses_cache_implicit_ttl_and_auto_preserve_input() {
    for ttl in [None, Some("30m"), Some("12h")] {
        let mut options = json!({});
        if let Some(ttl) = ttl {
            options["ttl"] = json!(ttl);
        }
        let config = PromptCacheConfig::from_options(&json!({
            "prompt_cache":{"capability":"responses","responses":options}
        }))
        .unwrap();
        let mut body = json!({"model":"actual-model", "input":[
            {"role":"system", "content":[{"type":"input_text","text":"rules"}]},
            {"type":"reasoning","encrypted_content":"opaque"},
            {"type":"function_call_output","call_id":"c","output":"result"}
        ], "tools":[{"type":"function","name":"read"}]});
        let original = body.clone();
        config
            .apply(&mut body, "http://localhost/responses", "p", None)
            .unwrap();
        let mut expected = json!({"mode":"implicit"});
        if let Some(ttl) = ttl {
            expected["ttl"] = json!(ttl);
        }
        assert_eq!(body["prompt_cache_options"], expected);
        body.as_object_mut().unwrap().remove("prompt_cache_options");
        body.as_object_mut().unwrap().remove("stream_options");
        assert_eq!(body, original);
    }
    let mut body = json!({"input":[]});
    PromptCacheConfig::default()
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
        json!({"mode":"implicit","policy":"stable_prefix"}),
        json!({"mode":"explicit"}),
        json!({"policy":"stable_prefix"}),
    ] {
        let value = json!({"capability":"responses","responses":responses});
        assert!(schema.validate(&value).is_err(), "{value}");
        assert!(
            PromptCacheConfig::from_options(&json!({"prompt_cache":value}))
                .is_err()
        );
    }
    for value in [
        json!({"responses":{}}),
        json!({"capability":"key","responses":{}}),
        json!({"capability":"responses","retention":"none","responses":{}}),
        json!({"capability":"responses","retention":"long"}),
        json!({"capability":"responses","long_retention":true}),
        json!({"capability":"responses","anthropic_control":true,"responses":{}}),
        json!({"retention":"long"}),
    ] {
        assert!(schema.validate(&value).is_err(), "{value}");
        assert!(matches!(
            PromptCacheConfig::from_options(&json!({"prompt_cache":value})),
            Err(Error::Configuration(_))
        ));
    }
    for value in [
        json!({}),
        json!({"anthropic_control":true}),
        json!({"capability":"responses","responses":{
            "mode":"explicit","policy":"stable_prefix"}}),
        json!({"capability":"responses"}),
        json!({"capability":"responses","responses":{}}),
        json!({"capability":"responses","responses":{"ttl":"12h"}}),
        json!({"capability":"retention_24h","retention":"long"}),
        json!({"long_retention":true,"retention":"long"}),
    ] {
        schema.validate(&value).unwrap();
        PromptCacheConfig::from_options(&json!({"prompt_cache":value}))
            .unwrap();
    }
}

#[test]
fn responses_cache_parsed_document_rejects_duplicate_fields() {
    for text in [
        r#"{"responses":{"mode":"implicit","mode":"explicit"}}"#,
        r#"{"responses":{"ttl":"30m","ttl":"12h"}}"#,
        r#"{"responses":{},"responses":{}}"#,
        r#"{"capability":"key","capability":"responses"}"#,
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
                "options":{"prompt_cache":{"capability":"responses",
                    "responses":{"mode":"implicit","ttl":"12h"}}}
            }))
            .unwrap();
        let schema = Definition::new("options", descriptor.options.clone())
            .unwrap()
            .compile()
            .unwrap();
        assert_eq!(
            schema.validate(&provider.options).is_ok(),
            api == adapter::RESPONSES
        );
        assert_eq!(
            adapter::validate(&descriptor, &provider).is_ok(),
            api == adapter::RESPONSES
        );
        for field in ["mode", "ttl", "policy", "extra"] {
            let original = provider.options.clone();
            provider.options["prompt_cache"]["responses"][field] = Value::Null;
            assert!(matches!(
                adapter::validate(&descriptor, &provider),
                Err(Error::Configuration(_))
            ));
            provider.options = original;
        }
    }
}

#[test]
fn cache_scope_is_stable_across_runs_and_isolates_subagents() {
    let mut audit = crate::AuditLink {
        project: Some("hashed-project".into()),
        session: Some(7),
        agent: Some(11),
        run: Some(1),
        ..Default::default()
    };
    let scope = audit_cache_scope(Some(&audit)).unwrap();
    audit.run = Some(999);
    audit.request = Some(888);
    audit.attempt = 3;
    assert_eq!(audit_cache_scope(Some(&audit)), Some(scope.clone()));
    audit.agent = Some(12);
    assert_ne!(audit_cache_scope(Some(&audit)), Some(scope.clone()));
    audit.agent = Some(11);
    audit.session = Some(8);
    assert_ne!(audit_cache_scope(Some(&audit)), Some(scope.clone()));
    audit.session = None;
    assert!(audit_cache_scope(Some(&audit)).is_none());
    assert!(audit_cache_scope(None).is_none());
    assert_eq!(scope.len(), 64);
    assert!(!scope.contains("project"));
}

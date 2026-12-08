//! 缓存参数、字段兼容和用量语义的确定性测试；不请求外部供应商。
use super::*;

fn body() -> Value {
    json!({
        "model":"remote-model",
        "messages":[
            {"role":"system","content":"rules"},
            {"role":"user","content":"question"},
            {"role":"assistant","content":"answer"}
        ],
        "tools":[{"type":"function","function":{"name":"read"}}]
    })
}
#[test]
fn official_host_and_proxy_capability_are_not_substring_detection() {
    for endpoint in [
        "https://api.openai.com.evil.example/v1/chat/completions",
        "https://example.com/api.openai.com",
        "http://api.openai.com/v1/chat/completions",
        "https://api.openai.com:8443/v1/chat/completions",
    ] {
        let mut request = body();
        PromptCacheConfig::default()
            .apply(&mut request, endpoint, "provider", Some("session"))
            .unwrap();
        assert!(request.get("prompt_cache_key").is_none());
        assert!(request.get("prompt_cache_retention").is_none());
        assert!(request.get("stream_options").is_none());
    }
    let mut request = body();
    PromptCacheConfig::default()
        .apply(
            &mut request,
            "https://api.openai.com/v1/chat/completions",
            "provider",
            Some("session"),
        )
        .unwrap();
    assert_eq!(request["prompt_cache_key"].as_str().unwrap().len(), 64);
    assert!(request.get("prompt_cache_retention").is_none());
    assert_eq!(request["stream_options"]["include_usage"], true);
}
#[test]
fn explicit_short_omits_long_retention_on_official_host() {
    let mut request = body();
    PromptCacheConfig {
        retention: CacheRetention::Short,
        ..Default::default()
    }
    .apply(
        &mut request,
        "https://api.openai.com/v1/chat/completions",
        "provider",
        Some("session"),
    )
    .unwrap();
    assert_eq!(request["prompt_cache_key"].as_str().unwrap().len(), 64);
    assert!(request.get("prompt_cache_retention").is_none());
    assert_eq!(request["stream_options"]["include_usage"], true);
}
#[test]
fn none_removes_markers_and_unsupported_long_fails_explicitly() {
    let mut request = body();
    let original = request.clone();
    let disabled = PromptCacheConfig {
        retention: CacheRetention::None,
        key_mode: CacheKeyMode::Enabled,
        long_retention: true,
        stream_usage: Some(false),
        ..Default::default()
    };
    disabled
        .apply(&mut request, "http://localhost/", "p", Some("s"))
        .unwrap();
    assert_eq!(request, original);
    let mut policy = PromptCacheConfig {
        retention: CacheRetention::Long,
        key_mode: CacheKeyMode::Enabled,
        ..Default::default()
    };
    assert!(matches!(
        policy.apply(&mut request, "http://localhost/", "p", Some("s")),
        Err(Error::Configuration(_))
    ));
    assert!(request.get("prompt_cache_retention").is_none());
    policy.long_retention = true;
    policy
        .apply(&mut request, "http://localhost/", "p", Some("s"))
        .unwrap();
    assert_eq!(request["prompt_cache_retention"], "24h");
}
#[test]
fn anthropic_explicit_breakpoints_preserve_original_content() {
    let mut request = body();
    let original = request.clone();
    let policy = PromptCacheConfig {
        retention: CacheRetention::Long,
        anthropic_control: true,
        long_retention: true,
        ..Default::default()
    };
    policy
        .apply(&mut request, "http://localhost/", "p", None)
        .unwrap();
    let control = json!({"type":"ephemeral","ttl":"1h"});
    assert_eq!(request["tools"][0]["cache_control"], control);
    request["tools"][0]
        .as_object_mut()
        .unwrap()
        .remove("cache_control");
    for index in [0, 2] {
        assert_eq!(
            request["messages"][index]["content"][0]["cache_control"],
            control
        );
        request["messages"][index]["content"] =
            request["messages"][index]["content"][0]["text"].clone();
    }
    request.as_object_mut().unwrap().remove("stream_options");
    assert_eq!(request, original);
}
#[test]
fn keys_are_stable_scoped_and_contain_no_source_values() {
    let scope =
        prompt_cache_scope("private/project", 12, "conversation").unwrap();
    assert_eq!(
        scope,
        prompt_cache_scope("private/project", 12, "conversation").unwrap()
    );
    assert!(!scope.contains("private"));
    for other in [
        prompt_cache_scope("other", 12, "conversation"),
        prompt_cache_scope("private/project", 13, "conversation"),
        prompt_cache_scope("private/project", 12, "compression"),
    ] {
        assert_ne!(Some(scope.clone()), other);
    }
    assert!(prompt_cache_scope("", 12, "conversation").is_none());
    let policy = PromptCacheConfig {
        key_mode: CacheKeyMode::Enabled,
        ..Default::default()
    };
    let mut first = body();
    policy
        .apply(&mut first, "http://localhost/", "first", Some(&scope))
        .unwrap();
    let mut second = body();
    policy
        .apply(&mut second, "http://localhost/", "second", Some(&scope))
        .unwrap();
    assert_ne!(first["prompt_cache_key"], second["prompt_cache_key"]);
    second["model"] = json!("other-model");
    policy
        .apply(&mut second, "http://localhost/", "first", Some(&scope))
        .unwrap();
    assert_ne!(first["prompt_cache_key"], second["prompt_cache_key"]);
}
#[test]
fn usage_aliases_and_unknown_metrics_do_not_fabricate_hits() {
    for usage in [
        json!({"prompt_tokens":100,"completion_tokens":4,
            "prompt_tokens_details":{"cached_tokens":60,
                "cache_write_tokens":10}}),
        json!({"prompt_tokens":100,
            "completion_tokens":4,
            "prompt_cache_hit_tokens":60}),
        json!({"prompt_tokens":100,"completion_tokens":4,"cached_tokens":60}),
    ] {
        let parsed = ModelUsage::parse(&usage).unwrap().unwrap();
        assert_eq!(parsed.input, 100);
        assert_eq!(parsed.cache_read, Some(60));
        assert_eq!(
            parsed.uncached_input(),
            40 - parsed.cache_write.unwrap_or(0)
        );
    }
    let plain = ModelUsage::parse(&json!({"prompt_tokens":100}))
        .unwrap()
        .unwrap();
    assert_eq!(plain.cache_read, None);
    assert_eq!(plain.cache_write, None);
    assert!(ModelUsage::parse(&Value::Null).unwrap().is_none());
}
#[test]
fn malformed_usage_and_policy_are_rejected() {
    for usage in [
        json!({"prompt_tokens":-1}),
        json!({"prompt_tokens":"100"}),
        json!({"prompt_tokens":1,"cached_tokens":2}),
        json!({"prompt_tokens":u64::MAX,"prompt_tokens_details":{
            "cached_tokens":u64::MAX,"cache_write_tokens":1}}),
    ] {
        assert!(ModelUsage::parse(&usage).is_err());
    }
    for config in [
        json!({"unknown":true}),
        json!({"retention":"forever"}),
        json!({"retention":null}),
        json!({"key_mode":true}),
    ] {
        assert!(serde_json::from_value::<PromptCacheConfig>(config).is_err());
    }
    let schema = crate::settings::descriptor::openai_descriptor().options;
    for value in [
        json!({"prompt_cache":null}),
        json!({"prompt_cache":{"stream_usage":null}}),
        json!({"prompt_cache":{"retention":"forever"}}),
        json!({"prompt_cache":{"unknown":true}}),
    ] {
        assert!(
            crate::settings::descriptor::validate_value(
                "test", &schema, &value
            )
            .is_err()
        );
    }
    assert!(
        crate::settings::descriptor::validate_value(
            "test",
            &schema,
            &json!({})
        )
        .is_ok()
    );
}

#[test]
fn cache_policy_schema_and_parser_reject_each_invalid_variant() {
    let schema = crate::settings::descriptor::openai_descriptor().options;
    for (name, policy) in [
        ("null policy", Value::Null),
        ("null stream usage", json!({"stream_usage":null})),
        ("unknown retention", json!({"retention":"forever"})),
        ("null retention", json!({"retention":null})),
        ("wrong key mode type", json!({"key_mode":true})),
        ("unknown field", json!({"unknown":true})),
    ] {
        assert!(
            serde_json::from_value::<PromptCacheConfig>(policy.clone())
                .is_err(),
            "parser accepted {name}"
        );
        assert!(
            crate::settings::descriptor::validate_value(
                "cache-policy",
                &schema,
                &json!({"prompt_cache":policy}),
            )
            .is_err(),
            "schema accepted {name}"
        );
    }
    let default = serde_json::to_value(PromptCacheConfig::default()).unwrap();
    assert!(default.get("stream_usage").is_none());
    serde_json::from_value::<PromptCacheConfig>(default.clone()).unwrap();
    crate::settings::descriptor::validate_value(
        "cache-policy",
        &schema,
        &json!({"prompt_cache":default}),
    )
    .unwrap();
}

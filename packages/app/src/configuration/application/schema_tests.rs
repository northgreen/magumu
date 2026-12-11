//! 独立 JSON 样本同时对照文档编译、标准校验器与运行时入口。
use super::*;
use composition_config::{CompiledDefinition, Definition};
use serde_json::{Value, json};

fn compiled() -> CompiledDefinition {
    Definition::typed::<Config>("agent")
        .unwrap()
        .compile()
        .unwrap()
}

// 样本不从 Config::default 或序列化反推，避免两端错误互相自证。
fn document() -> Value {
    json!({"roles": [{
        "name": "reader",
        "system_prompt": "只读规则",
        "tools": []
    }],
    "providers": [{
        "name": "local",
        "adapter": "openai",
        "endpoint": "http://localhost:8000/v1",
        "models": [{
            "name": "chat",
            "model": "chat-model",
            "context_length": 32768
        }]
    }]})
}

fn assert_accepts(schema: &CompiledDefinition, value: &Value) -> Config {
    schema.validate(value).unwrap();
    Config::parse(&value.to_string()).unwrap()
}

#[test]
fn adapter_cache_schema_uses_real_defaults_and_enum_encoding() {
    let schema =
        Definition::typed::<magumu_run_controller::PromptCacheConfig>("cache")
            .unwrap()
            .compile()
            .unwrap();
    let config: magumu_run_controller::PromptCacheConfig =
        schema.decode(json!({})).unwrap();
    assert_eq!(serde_json::to_value(config.retention).unwrap(), "auto");
    assert_eq!(serde_json::to_value(config.key_mode).unwrap(), "auto");
    assert_eq!(config.stream_usage, None);
    schema.validate(&json!({"retention": "none"})).unwrap();
    assert!(schema.validate(&json!({"retention": "None"})).is_err());
    assert!(schema.validate(&json!({"unknown": true})).is_err());
}

#[test]
fn complete_schema_passes_documentation_and_serde_defaults() {
    let schema = compiled();
    let config = assert_accepts(&schema, &document());
    assert_eq!(config.max_agents, 4);
    assert_eq!(config.max_per_model, None);
    assert_eq!(config.max_steps, Some(32));
    assert!(config.roles[0].confirm_write);
    assert_eq!(config.providers[0].timeouts.connect_ms, Some(30_000));
    assert_eq!(config.providers[0].retry.max_attempts, Some(1));
    let root = schema.schema();
    assert!(root["properties"].get("version").is_none());
    for key in ["context_limit", "output_reserve"] {
        assert!(root["properties"].get(key).is_none());
    }
    assert_eq!(root["additionalProperties"], false);
}

#[test]
fn independent_invalid_samples_fail_schema_and_runtime() {
    let schema = compiled();
    let cases = [
        ("/version", json!(1)),
        ("/version", json!(3)),
        ("/max_agents", json!(0)),
        ("/max_per_model", json!(0)),
        ("/max_per_model", json!(-1)),
        ("/max_per_model", json!(1.5)),
        ("/max_per_model", json!("2")),
        ("/max_steps", json!(0)),
        ("/roles", json!([])),
        ("/roles/0/tools", json!(["read", "read"])),
        ("/roles/0/tools", json!([""])),
        ("/providers/0/max_concurrent", json!(0)),
        ("/providers/0/max_concurrent", json!(1025)),
        ("/providers/0/models", json!([])),
        ("/providers/0/models/0/context_length", json!(1025)),
        ("/providers/0/retry", json!({"max_attempts": 0})),
        ("/providers/0/retry", json!({"max_attempts": -1})),
        ("/providers/0/retry", json!({"max_attempts": 1.5})),
        ("/providers/0/retry", json!({"max_attempts": "11"})),
        ("/providers/0/retry", json!({"initial_delay_ms": 0})),
        ("/providers/0/retry", json!({"statuses": [401]})),
        ("/providers/0/timeouts", json!({"connect_ms": 0})),
        ("/providers/0/options", json!([])),
        ("/providers/0/models/0/parameters", json!(false)),
        ("/providers/0/models/0/output_limit", json!(0)),
        ("/providers/0/models/0/output_reserve", json!(0)),
        ("/providers/0/models/0/max_output_tokens", json!(0)),
    ];
    for (pointer, invalid) in cases {
        let mut value = document();
        // 可选字段起初不存在；直接插入，目标 pointer 可以尚未存在。
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        value.pointer_mut(parent).unwrap()[key] = invalid;
        assert!(schema.validate(&value).is_err(), "schema: {pointer}");
        assert!(
            Config::parse(&value.to_string()).is_err(),
            "runtime: {pointer}"
        );
    }
    for (key, value) in [
        ("context_limit", json!(32768)),
        ("output_reserve", json!(4096)),
        ("unknown", json!(true)),
        ("maxAgents", json!(4)),
        ("tool_retention", json!({"read": 1025})),
    ] {
        let mut input = document();
        input[key] = value;
        assert!(schema.validate(&input).is_err(), "schema: {key}");
        assert!(Config::parse(&input.to_string()).is_err(), "runtime: {key}");
    }
}

#[test]
fn max_per_model_accepts_null_and_positive_limits() {
    let schema = compiled();
    for limit in [None, Some(1usize), Some(8)] {
        let mut value = document();
        value["max_per_model"] = json!(limit);
        let config = assert_accepts(&schema, &value);
        assert_eq!(config.max_per_model, limit);
    }
}

#[test]
fn retry_attempts_accept_null_and_full_positive_u64_range() {
    let schema = compiled();
    // 迁移回归：无限重试及旧上限之外的正整数同时通过两个入口。
    for attempts in [None, Some(11), Some(u64::MAX)] {
        let mut value = document();
        value["providers"][0]["retry"] = json!({"max_attempts": attempts});
        let config = assert_accepts(&schema, &value);
        assert_eq!(config.providers[0].retry.max_attempts, attempts);
    }
}

#[test]
fn nullable_timeouts_and_output_limit_follow_actual_serde() {
    let schema = compiled();
    let mut value = document();
    value["providers"][0]["timeouts"] = json!({
        "connect_ms": null,
        "response_headers_ms": null,
        "read_idle_ms": null
    });
    value["providers"][0]["retry"] = json!({"max_attempts": 10});
    let config = assert_accepts(&schema, &value);
    assert_eq!(config.providers[0].timeouts.connect_ms, None);
    assert_eq!(config.providers[0].timeouts.response_headers_ms, None);
    assert_eq!(config.providers[0].timeouts.read_idle_ms, None);
    assert_eq!(config.providers[0].models[0].output_limit(), None);
    assert_eq!(config.providers[0].models[0].output_reserve(), 4096);

    value["providers"][0]["models"][0]["max_output_tokens"] = json!(2048);
    let omitted = assert_accepts(&schema, &value);
    value["providers"][0]["models"][0]["output_limit"] = Value::Null;
    let null = assert_accepts(&schema, &value);
    assert_eq!(omitted.providers[0].models[0].output_limit(), Some(2048));
    assert_eq!(null.providers[0].models[0].output_limit(), Some(2048));
    assert_eq!(null.providers[0].models[0].output_limit, None);
    assert_eq!(null.providers[0].models[0].output_reserve(), 2048);

    value["providers"][0]["models"][0]["output_limit"] = json!(1024);
    let explicit = assert_accepts(&schema, &value);
    assert_eq!(explicit.providers[0].models[0].output_limit(), Some(1024));
    // 请求输出上限不改变输入预算预留。
    assert_eq!(explicit.providers[0].models[0].output_reserve(), 2048);
}

#[test]
fn open_backend_and_tagged_assembly_keep_original_encoding() {
    let schema = compiled();
    let mut value = document();
    value["components"] = json!([{
        "name": "extension",
        "backend": "future-runtime",
        "path": "extension.module",
        "target": {"kind": "model", "alias": "standalone"}
    }]);
    let config = assert_accepts(&schema, &value);
    assert_eq!(config.components[0].backend.as_str(), "future-runtime");
    assert_eq!(
        serde_json::to_value(&config.components[0].backend).unwrap(),
        json!("future-runtime")
    );
    value["components"][0]["backend"] = json!({"Future": "runtime"});
    assert!(schema.validate(&value).is_err());
    assert!(Config::parse(&value.to_string()).is_err());

    // Shape 保持原始大写标签；没有把 Assembly 或 Contract 降成 Value。
    let shape = Definition::typed::<composition_compat::Shape>("shape")
        .unwrap()
        .compile()
        .unwrap();
    shape.validate(&json!({"kind": "String"})).unwrap();
    assert!(shape.validate(&json!({"kind": "string"})).is_err());
    value["components"][0]["backend"] = json!("future-runtime");
    value["components"][0]["target"] = json!({
        "kind": "assembly",
        "definition": {
            "name": "subgraph",
            "factory": {
                "backend": "future-runtime",
                "version": 1,
                "source": "source",
                "backend_options": {},
                "limits": {}
            },
            "input": {"kind": "Null"},
            "types": {},
            "requires": [],
            "provides": [{
                "interface": {
                    "namespace": "example",
                    "name": "service",
                    "major": 1
                },
                "types": {},
                "methods": {
                    "invoke": {
                        "arguments": [],
                        "output": {"kind": "Null"}
                    }
                }
            }],
            "children": []
        },
        "inputs": null
    });
    let original = assert_accepts(&schema, &value);
    let encoded = serde_json::to_value(&original).unwrap();
    let envelope = &encoded["components"][0]["target"]["inputs"];
    assert_eq!(envelope["$composition_input"]["version"], 1);
    assert_eq!(envelope["$composition_input"]["value"]["kind"], "Null");
    assert_accepts(&schema, &encoded);

    let requirement = json!({
        "target": value["components"][0]["target"]["definition"]["provides"][0].clone(),
        "presence": "Optional",
    });
    value["components"][0]["target"]["definition"]["requires"] =
        json!([requirement]);
    assert_accepts(&schema, &value);
    let mut invalid = value.clone();
    invalid["components"][0]["target"]["definition"]["requires"][0]["extra"] =
        json!(true);
    assert!(schema.validate(&invalid).is_err());
    assert!(Config::parse(&invalid.to_string()).is_err());
    invalid = value.clone();
    invalid["components"][0]["target"]["definition"]["requires"][0]["presence"] =
        json!("Maybe");
    assert!(schema.validate(&invalid).is_err());
    assert!(Config::parse(&invalid.to_string()).is_err());

    let factory =
        &mut value["components"][0]["target"]["definition"]["factory"];
    factory["backend_options"] = json!([]);
    assert!(schema.validate(&value).is_err());
    assert!(Config::parse(&value.to_string()).is_err());
    let assembly = schema.schema()["definitions"]["AssemblyDefinition"].clone();
    assert_eq!(assembly["additionalProperties"], false);
    for key in [
        "factory", "input", "types", "requires", "provides", "children",
    ] {
        assert!(assembly["properties"].get(key).is_some(), "{key}");
    }
}

#[test]
fn knowledge_and_retrieval_numeric_boundaries_match_runtime() {
    let schema = compiled();
    let mut value = document();
    value["knowledge"] = json!({
        "enabled": false,
        "model": "",
        "schedule_ms": 1,
        "lease_ms": 3,
        "window_ms": 1,
        "max_request_tokens": 1,
        "window_tokens": 1
    });
    assert_accepts(&schema, &value);
    for (key, invalid) in [
        ("schedule_ms", json!(0)),
        ("lease_ms", json!(2)),
        ("window_ms", json!(31_622_400_001_u64)),
        ("max_request_tokens", json!(0)),
        ("window_tokens", json!(0)),
        ("window_money_micros", json!(u64::MAX)),
        ("window_tokens", json!(9_223_372_036_854_775_808_u64)),
    ] {
        let mut input = value.clone();
        input["knowledge"][key] = invalid;
        assert!(schema.validate(&input).is_err(), "schema: {key}");
        assert!(Config::parse(&input.to_string()).is_err(), "runtime: {key}");
    }
    value["retrieval"] = json!({
        "git": {"limit": 1, "before_unix_seconds": 0, "timeout_ms": 1}
    });
    assert_accepts(&schema, &value);
    for (key, invalid) in [
        ("limit", json!(0)),
        ("limit", json!(1001)),
        ("timeout_ms", json!(60_001)),
        ("before_unix_seconds", json!(u64::MAX)),
    ] {
        let mut input = value.clone();
        input["retrieval"]["git"][key] = invalid;
        assert!(schema.validate(&input).is_err(), "schema: {key}");
        assert!(Config::parse(&input.to_string()).is_err(), "runtime: {key}");
    }
}

#[test]
fn runtime_only_dependencies_remain_explicit() {
    let schema = compiled();
    let mut value = document();
    value["providers"][0]["models"][0]["context_length"] = json!(1026);
    value["providers"][0]["models"][0]["output_reserve"] = json!(1);
    assert_accepts(&schema, &value);
    value["providers"][0]["models"][0]["context_length"] = json!(4096);
    value["providers"][0]["models"][0]["output_reserve"] = json!(4096);
    // 标准 Draft-07 不比较两个实例字段的数值，运行时仍拒绝超预算。
    schema.validate(&value).unwrap();
    assert!(Config::parse(&value.to_string()).is_err());

    // 重复键在进入 JSON 值之前由独立的文档解析器拒绝。
    assert!(Config::parse("{\"version\":2,\"version\":2}").is_err());
}

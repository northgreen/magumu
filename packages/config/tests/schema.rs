//! 从真实Rust类型到文档Schema和标准校验，所有配置均为测试值。
use composition_config::{Definition, ErrorKind, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// 完整根引用上下文与同名定义的完整内容共同决定示例有效性。
#[test]
fn examples_keep_root_refs_and_exact_escaped_paths() {
    let _scope = composition_config::CompilationScope::enter();
    let mut schema = json!({
        "$id": "https://example.test/settings",
        "description": "根配置",
        "type": "object",
        "definitions": {
            "name": {
                "description": "名称",
                "type": "string",
                "pattern": "^valid$",
                "examples": ["valid"]
            }
        },
        "properties": {
            "nested/name": {
                "$ref": "#/definitions/name",
                "default": "valid",
                "examples": ["valid"]
            }
        },
        "additionalProperties": false
    });
    for _ in 0..2 {
        Definition::new("example.cache", schema.clone())
            .unwrap()
            .compile()
            .unwrap();
    }
    schema["properties"]["nested/name"]["examples"] = json!(["invalid"]);
    let error = Definition::new("example.cache", schema)
        .unwrap()
        .compile()
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::InvalidExample);
    assert_eq!(error.pointer, "/properties/nested~1name");
}

/// 逐字段 default/examples 的编译成本基准，保留标准拒绝语义。
#[test]
#[ignore = "explicit schema compilation benchmark"]
fn repeated_example_compilation_benchmark() {
    let fields = (0..100)
        .map(|index| {
            (
                format!("field_{index}"),
                json!({
                    "description": "受限字段",
                    "type": "string",
                    "pattern": "^[a-z]{1,32}$",
                    "default": "valid",
                    "examples": ["one", "two"]
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let definition = Definition::new(
        "example.benchmark",
        json!({
            "description": "完整配置",
            "type": "object",
            "properties": fields,
            "additionalProperties": false
        }),
    )
    .unwrap();
    let start = std::time::Instant::now();
    for _ in 0..5 {
        definition.compile().unwrap();
    }
    eprintln!(
        "schema_100_fields_5_rounds_ms={}",
        start.elapsed().as_millis()
    );
}

fn idle_default() -> Option<u64> {
    Some(30_000)
}
/// 请求的空闲读取策略。
#[derive(Serialize, Deserialize, JsonSchema, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Waiting {
    /// 空闲毫秒数；省略采用30000，显式null无限等待。
    #[serde(default = "idle_default")]
    #[schemars(range(min = 1))]
    read_idle_ms: Option<u64>,
}
#[test]
fn rust_docs_defaults_and_nullable_values_share_the_actual_serde_contract() {
    let schema = Definition::typed::<Waiting>("example.transport")
        .unwrap()
        .compile()
        .unwrap();
    assert_eq!(schema.schema()["description"], "请求的空闲读取策略。");
    let field = &schema.schema()["properties"]["read_idle_ms"];
    assert!(field["description"].as_str().unwrap().contains("显式null"));
    assert_eq!(field["default"], 30_000);
    assert_eq!(
        schema.decode::<Waiting>(json!({})).unwrap().read_idle_ms,
        Some(30_000)
    );
    assert_eq!(
        schema
            .decode::<Waiting>(json!({"read_idle_ms":null}))
            .unwrap()
            .read_idle_ms,
        None
    );
    assert!(schema.validate(&json!({"read_idle_ms":0})).is_err());
    assert!(schema.validate(&json!({"unknown":true})).is_err());
}
#[test]
fn local_references_keep_description_and_example_constraints() {
    let definition = Definition::new(
        "example.references",
        json!({
            "description":"配置段", "type":"object",
            "definitions": {
                "positive": {"description":"正整数", "type":"integer", "minimum":1}
            },
            "properties": {"limit":{"$ref":"#/definitions/positive", "examples":[1, 8]}},
            "additionalProperties":false
        }),
    )
    .unwrap();
    let compiled = definition.compile().unwrap();
    assert!(compiled.validate(&json!({"limit":0})).is_err());
    assert!(compiled.validate(&json!({"limit":8})).is_ok());
    let mut invalid = compiled.schema().clone();
    invalid["properties"]["limit"]["examples"] = json!([0]);
    assert_eq!(
        Definition::new("example.references", invalid)
            .unwrap()
            .compile()
            .err()
            .unwrap()
            .kind,
        ErrorKind::InvalidExample
    );
}
#[test]
fn invalid_schema_missing_docs_remote_refs_and_bad_examples_fail_registration()
{
    for (schema, expected) in [
        (
            json!({"description":"root", "type":"object", "properties":{"x":{"type":"string"}}}),
            ErrorKind::MissingDescription,
        ),
        (
            json!({"description":"root", "type":"unrecognized"}),
            ErrorKind::InvalidSchema,
        ),
        (
            json!({"description":"root", "$ref":"https://invalid.example/schema"}),
            ErrorKind::InvalidSchema,
        ),
        (
            json!({"description":"root", "type":"integer", "minimum":1, "default":0}),
            ErrorKind::InvalidExample,
        ),
    ] {
        let error = Definition::new("example.invalid", schema)
            .unwrap()
            .compile()
            .err()
            .unwrap();
        assert_eq!(error.kind, expected);
    }
}
#[test]
fn schema_keywords_inside_example_data_are_not_treated_as_schema_references() {
    let schema = Definition::new(
        "example.data",
        json!({
            "description":"外部数据", "type":"object", "additionalProperties":true,
            "examples":[{"$ref":"https://not-a-schema.example/value"}]
        }),
    )
    .unwrap()
    .compile()
    .unwrap();
    assert!(schema.validate(&json!({"$ref":"data"})).is_ok());
}
#[test]
fn validation_errors_do_not_contain_the_rejected_secret_value() {
    let schema = Definition::new("example.secret", json!({
        "description":"秘密引用", "type":"object",
        "properties":{"api_key":{"description":"环境变量名称", "type":"string", "pattern":"^ENV_"}}
    })).unwrap().compile().unwrap();
    let error = schema
        .validate(&json!({"api_key":"SUPER_SECRET_ACTUAL_VALUE"}))
        .unwrap_err();
    assert_eq!(error.pointer, "/api_key");
    assert!(
        !format!("{error:?} {error}").contains("SUPER_SECRET_ACTUAL_VALUE")
    );
}
#[test]
fn documentation_changes_the_export_fingerprint_without_changing_validation() {
    let first = Definition::new(
        "example.version",
        json!({"description":"说明一", "type":"string"}),
    )
    .unwrap()
    .compile()
    .unwrap();
    let second = Definition::new(
        "example.version",
        json!({"description":"说明二", "type":"string"}),
    )
    .unwrap()
    .compile()
    .unwrap();
    assert_ne!(first.fingerprint(), second.fingerprint());
    assert!(first.validate(&json!("value")).is_ok());
    assert!(second.validate(&json!("value")).is_ok());
}

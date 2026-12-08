//! 无版本配置的保留策略也是严格schema，动态工具名无需提前注册。
use magumu::configuration::Config;
use magumu_run_controller::Error;
use serde_json::{Value, json};

fn document(retention: Value) -> String {
    let mut value = serde_json::to_value(Config::demo()).unwrap();
    value["tool_retention"] = retention;
    value.to_string()
}

#[test]
fn retention_schema_defaults_roundtrips_and_rejects_invalid_values() {
    let mut default = serde_json::to_value(Config::demo()).unwrap();
    default.as_object_mut().unwrap().remove("tool_retention");
    assert!(
        Config::parse(&default.to_string())
            .unwrap()
            .tool_retention
            .is_empty()
    );
    let config = Config::parse(&document(json!({
        "fs.read": 2,
        "ctx_expand": 1,
        "late.dynamic-tool": 0,
        "case.Sensitive": 1024
    })))
    .unwrap();
    let roundtrip =
        Config::parse(&serde_json::to_string(&config).unwrap()).unwrap();
    assert_eq!(roundtrip.tool_retention, config.tool_retention);
    for invalid in [
        json!(null),
        json!([]),
        json!(true),
        json!({"fs.read": null}),
        json!({"fs.read": "1"}),
        json!({"fs.read": true}),
        json!({"fs.read": -1}),
        json!({"fs.read": 1.5}),
        json!({"fs.read": 1025}),
        json!({"": 1}),
        json!({" fs.read": 1}),
        json!({"fs.read\n": 1}),
        json!({"fs.read": {"count": 1}}),
    ] {
        assert!(
            Config::parse(&document(invalid.clone())).is_err(),
            "{invalid}"
        );
    }
    let mut invalid = Config::demo();
    invalid.tool_retention.insert("fs.read".into(), 1025);
    assert!(matches!(invalid.validate(), Err(Error::Configuration(_))));
}

#[test]
fn duplicate_names_and_unknown_root_keys_remain_errors() {
    let input = document(json!({}));
    let duplicate = input.replace(
        "\"tool_retention\":{}",
        "\"tool_retention\":{\"fs.read\":1,\"fs.read\":2}",
    );
    assert_ne!(duplicate, input);
    assert!(Config::parse(&duplicate).is_err());
    let mut unknown = serde_json::to_value(Config::demo()).unwrap();
    unknown["tool_retentions"] = json!({});
    assert!(Config::parse(&unknown.to_string()).is_err());
}

#[test]
fn user_example_declares_the_packaged_retention_schema() {
    // package.sh直接复制此单一来源；测试不能依赖被忽略的dist构建产物。
    let mut document =
        Config::parse_document(include_str!("../../app/config.example.json"))
            .unwrap();
    // 应用来源边界认领编辑器元数据和文档设置，agent校验自身启动DTO。
    assert_eq!(document["$schema"], "schema/application.schema.json");
    document.as_object_mut().unwrap().remove("$schema");
    assert_eq!(document["documents"], json!({"optional_formats": true}));
    document.as_object_mut().unwrap().remove("documents");
    let config = Config::parse(&document.to_string()).unwrap();
    assert_eq!(config.tool_retention["fs.read"], 2);
    assert_eq!(config.tool_retention["ctx_expand"], 1);
}

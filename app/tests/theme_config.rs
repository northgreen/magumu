//! 无版本根配置的主题字段与统一重复键检查。
use magumu::configuration::Config;
use serde_json::json;

fn document(theme: serde_json::Value) -> String {
    let mut config = serde_json::to_value(Config::demo()).unwrap();
    config["theme"] = theme;
    config.to_string()
}
#[test]
fn root_theme_rejects_unknown_null_modes_and_assignment_fields() {
    for theme in [
        json!(null),
        json!({"unknown":true}),
        json!({"theme":"invalid name"}),
        json!({"color_mode":"rgb"}),
        json!({"color_mode":256}),
        json!({"color_mode":null}),
        json!({"overrides":{"palette":null}}),
        json!({
            "overrides": {
                "groups": {
                    "diagram.text": {
                        "kind": "link",
                        "group": "ui.text",
                        "foreground": "red"
                    }
                }
            }
        }),
        json!({"overrides":{"groups":{"diagram.text":{"kind":"style","add":["blink"]}}}}),
    ] {
        assert!(Config::parse(&document(theme.clone())).is_err(), "{theme}");
    }
    for mode in ["auto", "truecolor", "256", "16", "mono"] {
        assert!(Config::parse(&document(json!({"color_mode":mode}))).is_ok());
    }
    // 扩展名称由实际运行时注册表解析，配置层只约束名称格式。
    assert!(Config::parse(&document(json!({"theme":"custom-theme"}))).is_ok());
}
#[test]
fn root_theme_duplicate_keys_are_not_erased_by_deserialization() {
    let valid = document(json!({}));
    for replacement in [
        r#""theme":{"theme":"mocha","theme":"latte"}"#,
        r#""theme":{"overrides":{"palette":{"red":"red","red":"blue"}}}"#,
        r#""theme":{"overrides":{"groups":{"diagram.text":{"kind":"link","group":"ui.text"},"diagram.text":{"kind":"link","group":"ui.muted"}}}}"#,
    ] {
        let input = valid.replace(r#""theme":{}"#, replacement);
        assert_ne!(input, valid);
        assert!(Config::parse(&input).is_err(), "{input}");
    }
}

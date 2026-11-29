//! 组合配置入口使用同一声明目录，覆盖本地化与外部编辑器的隐式合并。
use magumu::configuration::discovery;
use serde_json::json;

#[test]
fn integrated_catalog_accepts_localized_editor_configuration() {
    for document in [
        json!({}),
        json!({
            "localization": {
                "language": "en-US",
            },
            "external_editor": {
                "argv": ["/usr/bin/editor", "literal"],
            },
        }),
    ] {
        let mut document = document;
        document["roles"] = json!([{
            "name": "reviewer",
            "system_prompt": "原始角色规则",
            "tools": [],
        }]);
        document["providers"] = json!([]);
        let catalog = discovery::catalog(&document).unwrap();
        let compiled = catalog.compile().unwrap();
        compiled.validate(&document).unwrap();
    }
}

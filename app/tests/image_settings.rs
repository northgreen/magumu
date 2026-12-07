//! 图片配置的目录Schema、严格反序列化与运行时预算使用同一契约。
use magumu::configuration::{Catalog, discovery};
use magumu_tui::configuration::ImageSettings;
use serde_json::json;

#[test]
fn image_configuration_schema_and_runtime_agree() {
    let compiled = Catalog::builtin()
        .unwrap()
        .definition("images")
        .unwrap()
        .compile()
        .unwrap();
    for value in [
        json!({}),
        json!({"protocol":"kitty"}),
        json!({"protocol":"disabled", "cache_bytes":1048576,
            "preview_pixels":4096, "probe_timeout_ms":1}),
    ] {
        compiled.validate(&value).unwrap();
        serde_json::from_value::<ImageSettings>(value)
            .unwrap()
            .validate()
            .unwrap();
    }
    for value in [
        json!({"protocol":"sixel"}),
        json!({"protocol":"iterm2"}),
        json!({"protocol":null}),
        json!({"cache_bytes":0}),
        json!({"cache_bytes":67108865}),
        json!({"preview_pixels":4095}),
        json!({"preview_pixels":1048577}),
        json!({"probe_timeout_ms":0}),
        json!({"probe_timeout_ms":151}),
        json!({"version":1}),
    ] {
        assert!(compiled.validate(&value).is_err(), "{value}");
        assert!(
            serde_json::from_value::<ImageSettings>(value)
                .map_or(true, |settings| settings.validate().is_err())
        );
    }
    let mut root =
        serde_json::to_value(magumu::configuration::Config::demo()).unwrap();
    root["images"] = json!({"protocol":"disabled"});
    Catalog::builtin()
        .unwrap()
        .compile()
        .unwrap()
        .validate(&root)
        .unwrap();
    magumu::configuration::Config::parse(
        &discovery::startup_document(&root).to_string(),
    )
    .unwrap();
}

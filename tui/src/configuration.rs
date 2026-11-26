//! TUI 发布的独立文件配置声明；不挂载 Desktop 或探测终端。
use schemars::JsonSchema;

/// 主题文件设置由 TUI 认领；沿用共享磁盘 DTO，不复制样式规则。
/// 颜色、链接环和 provider 可用性由 Appearance 的具名运行时检查负责。
pub fn theme_schema() -> serde_json::Value {
    // 类型化Reader核对完整Schema指纹，说明须由共享DTO声明，不能事后改写。
    schema_for::<next_agent::theme::ThemeConfig>()
}

/// 键位固定为独立 version1 文件；继承、动作和安全入口由编译器检查。
pub fn keymap_schema() -> serde_json::Value {
    let mut complete = schema_for::<crate::keymap::Config>();
    let definitions = complete
        .as_object_mut()
        .expect("Schema object")
        .remove("definitions")
        .unwrap_or_else(|| serde_json::json!({}));
    complete.as_object_mut().unwrap().remove("$schema");
    let association = serde_json::json!({
        "description":"编辑器使用的Schema URI，仅为文档关联；运行时不会访问网络。",
        "type":"string"
    });
    complete["properties"]["$schema"] = association.clone();
    serde_json::json!({
        "$schema":"http://json-schema.org/draft-07/schema#",
        "description":"键位文件支持完整version1定义，以及既有的物理键到动作名简写映射。动作可用性和安全入口由运行时编译器检查。",
        "definitions": definitions,
        "oneOf":[complete, {
            "description":"简写键映射：属性名是物理键，值是内置动作短名；省略完整模式定义时使用。",
            "type":"object",
            "properties":{"$schema":association},
            "not":{"required":["version"]},
            "additionalProperties":{
                "description":"内置动作短名；物理键语法由运行时检查。",
                "type":"string",
                "enum":crate::bindings::LEGACY_ACTIONS.iter().map(|(name, _)| *name).collect::<Vec<_>>()
            }
        }]
    })
}

fn schema_for<T: JsonSchema>() -> serde_json::Value {
    let schema = schemars::generate::SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<T>();
    serde_json::to_value(schema).expect("Schema contains JSON data")
}

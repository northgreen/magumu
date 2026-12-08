//! TUI 发布的独立文件配置声明；不挂载 Desktop 或探测终端。
use schemars::JsonSchema;
mod clipboard;
mod images;
mod notifications;
pub use notifications::{DesktopNotificationPolicy, NotificationSettings};
mod scroll;
pub mod theme;
pub use clipboard::ClipboardSettings;
pub use images::{ImageProtocol, ImageSettings};

/// 终端图片显示设置，由TUI发布，同一类型用于真实装配。
pub fn images_schema() -> serde_json::Value {
    schema_for::<ImageSettings>()
}
pub use scroll::ScrollSettings;

/// 主题文件设置由 TUI 认领；沿用共享磁盘 DTO，不复制样式规则。
/// 颜色、链接环和 provider 可用性由 Appearance 的具名运行时检查负责。
pub fn theme_schema() -> serde_json::Value {
    // 类型化Reader核对完整Schema指纹，说明须由共享DTO声明，不能事后改写。
    schema_for::<theme::ThemeConfig>()
}
/// 只读导出剪贴板所有者的配置Schema与中文字段说明。
pub fn clipboard_schema() -> serde_json::Value {
    schema_for::<ClipboardSettings>()
}

/// 独立严格键位文件；继承、动作和安全入口由编译器检查。
pub fn keymap_schema() -> serde_json::Value {
    let mut schema = schema_for::<crate::keymap::Config>();
    schema["properties"]["$schema"] = serde_json::json!({
        "description":"编辑器使用的Schema URI，仅为文档关联；运行时不会访问网络。",
        "type":"string"
    });
    schema["examples"] = serde_json::json!([
        {"modes":{"edit":{"extends":["vim"]}}},
        {"buffers":[{"buffer":"builtin.editor.2","mode":"vim"}]}
    ]);
    schema
}

fn schema_for<T: JsonSchema>() -> serde_json::Value {
    let schema = schemars::generate::SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<T>();
    serde_json::to_value(schema).expect("Schema contains JSON data")
}

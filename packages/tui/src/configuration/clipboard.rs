//! 文本剪贴板所有者的严格配置；OSC52只允许用户显式启用写入。
/// 剪贴板设置；平台后端始终优先，修改后重新启动应用。
#[derive(
    Clone,
    Debug,
    Default,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardSettings {
    /// 平台后端均不可用时允许OSC52写入当前终端，默认false。
    /// 仅写入，单次最多64KiB UTF-8；终端须允许剪贴板写入。
    pub osc52: bool,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_boolean_and_schema_share_defaults() {
        let settings: ClipboardSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.osc52);
        for text in [
            r#"{"osc52":null}"#,
            r#"{"osc52":1}"#,
            r#"{"osc52":"true"}"#,
            r#"{"read":true}"#,
        ] {
            assert!(serde_json::from_str::<ClipboardSettings>(text).is_err());
        }
        let schema = super::super::clipboard_schema();
        assert_eq!(schema["properties"]["osc52"]["type"], "boolean");
        assert_eq!(schema["additionalProperties"], false);
    }
}

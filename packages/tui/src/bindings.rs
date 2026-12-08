//! 严格键位文件直接引用Action，覆盖默认规则后统一编译。
use crossterm::event::KeyEvent;
use magumu_session_api::{Error, Result};

#[derive(Clone, Default)]
/// 已在边界验证的用户键位输入；实际路由使用编译后的动作规则。
pub struct Bindings {
    pub(crate) external_editor: crate::external_editor::Settings,
    pub(crate) clipboard: crate::configuration::ClipboardSettings,
    pub(crate) notifications: crate::configuration::NotificationSettings,
    config: Option<crate::keymap::Config>,
}
impl Bindings {
    /// 可信启动装配注入系统通知策略，与键位文件独立。
    pub fn with_notifications(
        mut self,
        settings: crate::configuration::NotificationSettings,
    ) -> Self {
        self.notifications = settings;
        self
    }
    /// 验证并应用受信外部编辑器argv；非法参数返回Configuration。
    pub fn with_external_editor(
        mut self,
        settings: crate::external_editor::Settings,
    ) -> Result<Self> {
        settings.validate()?;
        self.external_editor = settings;
        Ok(self)
    }
    /// 可信启动装配注入剪贴板设置；普通Keymap文件无法启用OSC52。
    pub fn with_clipboard(
        mut self,
        settings: crate::configuration::ClipboardSettings,
    ) -> Self {
        self.clipboard = settings;
        self
    }
    /// 解析JSONC键位并严格校验，合并默认规则并编译；保留安全入口。
    /// 用户文件没有版本字段，重复键和未知字段均在边界拒绝。
    pub fn parse(text: &str) -> Result<Self> {
        let parsed = composition_config::ParsedDocument::parse(text)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        Self::from_document(parsed.into_value())
    }
    /// 应用已解析的用户键位，保留具名动作编译检查。
    pub fn from_document(value: serde_json::Value) -> Result<Self> {
        if value.get("version").is_some() {
            return Err(Error::Configuration(
                "请删除Keymap根字段 version".into(),
            ));
        }
        let config = serde_json::from_value(value)?;
        let bindings = Self {
            config: Some(config),
            clipboard: Default::default(),
            notifications: Default::default(),
            external_editor: Default::default(),
        };
        bindings.compiled()?;
        Ok(bindings)
    }

    pub(crate) fn compiled(&self) -> Result<crate::keymap::Keymaps> {
        let mut config = crate::keymap::defaults();
        let mut sources = vec![config.clone()];
        if let Some(user) = &self.config {
            let mut user = user.clone();
            user.normalize_contribution()?;
            user.tag("user");
            sources.push(user.clone());
            config.overlay(user);
        }
        for action in ["ui.quit", "ui.cancel"] {
            if !config.global.iter().any(|binding| {
                binding.keys.len() == 1
                    && binding.action.as_deref() == Some(action)
            }) {
                return Err(Error::Configuration(format!(
                    "必须保留无条件入口：{action}"
                )));
            }
        }
        let mut compiled = crate::keymap::Keymaps::compile(config)?;
        compiled.record_sources(&sources);
        Ok(compiled)
    }
}

pub(crate) fn parse_key(text: &str) -> Result<KeyEvent> {
    crate::keymap::parse_key(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #[test]
        fn parsed_boundary_preserves_required_safety_entries(
            action in prop_oneof![Just("ui.quit"), Just("ui.cancel")],
        ) {
            let entries: Vec<_> = crate::keymap::defaults().global.into_iter()
                .filter(|binding| binding.action.as_deref() == Some(action))
                .map(|binding| serde_json::json!({
                    "keys": binding.keys, "consume": true,
                })).collect();
            let value = serde_json::json!({"global": entries});
            let text = value.to_string();
            let a = Bindings::parse(&text).err().unwrap().to_string();
            let b = Bindings::from_document(value).err().unwrap().to_string();
            prop_assert!(a.contains(action));
            prop_assert_eq!(a, b);
        }

        #[test]
        fn parsed_and_text_boundaries_have_identical_compilation(
            key in "[a-z]{1,3}",
            action in prop_oneof![Just("ui.quit"), Just("ui.cancel"),
                Just("ui.missing")],
            version in any::<bool>(),
            unknown in any::<bool>(),
            null in any::<bool>(),
        ) {
            let mut value = serde_json::json!({
                "global": [{ "keys": [key], "action": action }],
            });
            if version { value["version"] = 1.into(); }
            if unknown { value["unknown"] = true.into(); }
            if null { value["global"] = serde_json::Value::Null; }
            let text = value.to_string();
            let text = format!("/*中😀*/{},}}", &text[..text.len()-1]);
            let a = Bindings::parse(&text).map(|_| ())
                .map_err(|e| e.to_string());
            let b = Bindings::from_document(value).map(|_| ())
                .map_err(|e| e.to_string());
            prop_assert_eq!(a, b);
        }
    }

    #[test]
    fn strict_file_rejects_legacy_and_duplicate_fields() {
        assert!(Bindings::parse(r#"{"global":[]}"#).is_ok());
        for text in [
            r#"{"Ctrl+j":"newline"}"#,
            r#"{"version":1}"#,
            r#"{"version":2}"#,
            r#"{"global":[],"global":[]}"#,
        ] {
            assert!(Bindings::parse(text).is_err(), "{text}");
        }
    }
}

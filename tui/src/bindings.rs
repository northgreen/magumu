//! 严格键位文件直接引用Action，覆盖默认规则后统一编译。
use crossterm::event::KeyEvent;
use magumu_agent::{Error, Result};

#[derive(Clone, Default)]
/// 已在边界验证的用户键位输入；实际路由使用编译后的动作规则。
pub struct Bindings {
    pub(crate) external_editor: crate::external_editor::Settings,
    pub(crate) clipboard: crate::configuration::ClipboardSettings,
    config: Option<crate::keymap::Config>,
}
impl Bindings {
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
    pub fn with_clipboard(mut self, settings: crate::configuration::ClipboardSettings) -> Self {
        self.clipboard = settings;
        self
    }
    /// 解析严格JSON键位，合并默认规则并编译；安全入口必须保留。
    /// 用户文件没有版本字段，重复键和未知字段均在边界拒绝。
    pub fn parse(text: &str) -> Result<Self> {
        let value = magumu_agent::Config::parse_document(text)?;
        if value.get("version").is_some() {
            return Err(Error::Configuration("请删除Keymap根字段 version".into()));
        }
        let config = serde_json::from_value(value)?;
        let bindings = Self {
            config: Some(config),
            clipboard: Default::default(),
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
            if !config
                .global
                .iter()
                .any(|binding| binding.keys.len() == 1 && binding.action.as_deref() == Some(action))
            {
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

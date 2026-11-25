//! 新配置直接引用Action；旧扁平配置只在边界转换，生产输入不做物理键重映射
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use next_agent::{Error, Result};
use std::collections::BTreeMap;
#[derive(Clone, Default)]
/// 已在边界验证的用户键位输入；生产只使用编译后的动作规则
pub struct Bindings {
    legacy: BTreeMap<String, String>,
    config: Option<crate::keymap::Config>,
}
pub(crate) const LEGACY_ACTIONS: &[(&str, &str)] = &[
    ("send", "edit.submit"),
    ("newline", "edit.newline"),
    ("cancel", "ui.cancel"),
    ("quit", "ui.quit"),
    ("agents", "ui.view.agents"),
    ("tasks", "ui.view.tasks"),
    ("inbox", "ui.view.inbox"),
    ("runtime", "ui.view.runtime"),
    ("palette", "ui.detail.palette"),
];
fn legacy_action(action: &str) -> Result<&'static str> {
    LEGACY_ACTIONS
        .iter()
        .find(|(name, _)| *name == action)
        .map(|(_, action)| *action)
        .ok_or_else(|| Error::Configuration(format!("unknown key action {action}")))
}
impl Bindings {
    /// 解析JSON键位，合并默认规则并实际编译验证；非法定义返回配置/JSON错误
    ///
    /// 显式version只接受1，退出与取消必须保留无条件入口；不读全局配置文件
    pub fn parse(text: &str) -> Result<Self> {
        let value: serde_json::Value = serde_json::from_str(text)?;
        let bindings = if value.get("version").is_some() {
            let config: crate::keymap::Config = serde_json::from_value(value)?;
            if config.version != 1 {
                return Err(Error::Configuration("keymap.version必须为1".into()));
            }
            Self {
                legacy: BTreeMap::new(),
                config: Some(config),
            }
        } else {
            let values: BTreeMap<String, String> = serde_json::from_value(value)?;
            let mut legacy = BTreeMap::new();
            for (key, action) in values {
                let normalized = crate::keymap::key_name(parse_key(&key)?);
                legacy_action(&action)?;
                if legacy.insert(normalized, action).is_some() {
                    return Err(Error::Configuration("duplicate key binding".into()));
                }
            }
            Self {
                legacy,
                config: None,
            }
        };
        bindings.compiled()?;
        Ok(bindings)
    }
    pub(crate) fn compiled(&self) -> Result<crate::keymap::Keymaps> {
        let mut config = crate::keymap::defaults();
        if let Some(user) = &self.config {
            let mut user = user.clone();
            user.normalize_contribution()?;
            user.tag("user");
            config.overlay(user);
        }
        for (key, action) in &self.legacy {
            let binding = crate::keymap::Binding::action(&[key], legacy_action(action)?);
            for (name, mode) in &mut config.modes {
                let mut local = binding.clone();
                if action == "send" {
                    local.action = Some(
                        match name.as_str() {
                            "candidates" => "candidate.submit",
                            "palette" => "palette.submit",
                            _ => "edit.submit",
                        }
                        .into(),
                    );
                }
                local.origin = "legacy-user".into();
                mode.bindings.retain(|old| old.keys != local.keys);
                mode.bindings.push(local);
            }
            config
                .global
                .retain(|old| !old.keys.starts_with(&binding.keys));
            config.global.push(binding);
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
        crate::keymap::Keymaps::compile(config)
    }
    /// 旧Rust调用者兼容门面；生产链只使用compiled，不再通过此方法路由
    pub fn map(&self, key: KeyEvent) -> KeyEvent {
        let Some(action) = self.legacy.get(&crate::keymap::key_name(key)) else {
            return key;
        };
        match action.as_str() {
            "send" => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            "newline" => KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
            "cancel" => KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            "quit" => KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            "agents" => KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT),
            "tasks" => KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT),
            "inbox" => KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT),
            "runtime" => KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT),
            _ => KeyEvent::new(KeyCode::F(9), KeyModifiers::NONE),
        }
    }
}
pub(crate) fn parse_key(text: &str) -> Result<KeyEvent> {
    crate::keymap::parse_key(text)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_keys_are_checked() {
        let b = Bindings::parse(r#"{"Ctrl+j":"newline","F10":"quit"}"#).unwrap();
        assert_eq!(
            b.map(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL))
                .code,
            KeyCode::Enter
        );
        assert!(Bindings::parse(r#"{"wat":"quit"}"#).is_err());
        assert!(Bindings::parse(r#"{"F1":"unknown"}"#).is_err());
        assert!(Bindings::parse(r#"{"version":2}"#).is_err());
        assert!(Bindings::parse(r#"{"Ctrl+Alt+x":"quit","Alt+Ctrl+x":"cancel"}"#).is_err());
    }
    #[test]
    fn custom_view_actions_target_alt_digit_shortcuts() {
        let b = Bindings::parse(
            r#"{"Ctrl+a":"agents","Ctrl+t":"tasks","Ctrl+i":"inbox","Ctrl+r":"runtime"}"#,
        )
        .unwrap();
        for (physical, digit) in [('a', '1'), ('t', '2'), ('i', '3'), ('r', '4')] {
            assert_eq!(
                b.map(KeyEvent::new(
                    KeyCode::Char(physical),
                    KeyModifiers::CONTROL
                )),
                KeyEvent::new(KeyCode::Char(digit), KeyModifiers::ALT)
            );
        }
        for index in 1..=4 {
            let key = KeyEvent::new(KeyCode::F(index), KeyModifiers::NONE);
            assert_eq!(Bindings::default().map(key), key);
        }
    }
}

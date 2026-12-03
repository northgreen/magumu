//! 与终端和业务执行解耦的键位编译器；输入状态由Desktop持有
mod config;
mod defaults;
mod matcher;
pub(crate) mod registry;
mod sizing;
mod which_key;
mod wire;
pub use config::{
    Binding, BufferRule, Config, Hydra, InputBehavior, Mode, Target, When,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
pub(crate) use defaults::defaults;
use magumu_orchestration::{Error, Result};
pub use matcher::{
    BindingEntry, BindingStatus, Context, Continuation, InputState, Keymaps,
    Resolution,
};
pub use which_key::WhichKeySettings;
/// 解析规范按键名称，支持Ctrl/Alt/Shift、编辑键及F1–F24
///
/// 空键、重复修饰键和未知名称返回Configuration；BackTab规范为Shift+Tab
pub fn parse_key(text: &str) -> Result<KeyEvent> {
    let mut modifiers = KeyModifiers::NONE;
    let mut parts = text.split('+').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            let code = match part {
                "Enter" => KeyCode::Enter,
                "Tab" => KeyCode::Tab,
                "BackTab" => {
                    modifiers |= KeyModifiers::SHIFT;
                    KeyCode::Tab
                }
                "Esc" => KeyCode::Esc,
                "Space" => KeyCode::Char(' '),
                "Plus" => KeyCode::Char('+'),
                "Up" => KeyCode::Up,
                "Down" => KeyCode::Down,
                "Left" => KeyCode::Left,
                "Right" => KeyCode::Right,
                "Home" => KeyCode::Home,
                "End" => KeyCode::End,
                "PageUp" => KeyCode::PageUp,
                "PageDown" => KeyCode::PageDown,
                "Backspace" => KeyCode::Backspace,
                "Delete" => KeyCode::Delete,
                v if v.starts_with('F') && v.len() > 1 => {
                    let number = v[1..].parse::<u8>().map_err(|_| {
                        Error::Configuration("无效功能键".into())
                    })?;
                    if !(1..=24).contains(&number) {
                        return Err(Error::Configuration(
                            "功能键范围F1–F24".into(),
                        ));
                    }
                    KeyCode::F(number)
                }
                v if v.chars().count() == 1 => {
                    KeyCode::Char(v.chars().next().unwrap())
                }
                _ => {
                    return Err(Error::Configuration(format!(
                        "无效按键：{text}"
                    )));
                }
            };
            return Ok(KeyEvent::new(code, modifiers));
        }
        let flag = match part {
            "Ctrl" => KeyModifiers::CONTROL,
            "Alt" => KeyModifiers::ALT,
            "Shift" => KeyModifiers::SHIFT,
            _ => {
                return Err(Error::Configuration(format!(
                    "无效修饰键：{part}"
                )));
            }
        };
        if modifiers.contains(flag) {
            return Err(Error::Configuration(format!("重复修饰键：{part}")));
        }
        modifiers |= flag;
    }
    Err(Error::Configuration("按键为空".into()))
}
/// 生成稳定键名；可打印大写字符已携带Shift语义，避免终端重复修饰导致失配。
/// 字符绑定与真实输入共用此规范化，BackTab统一为Shift+Tab。
pub fn key_name(mut key: KeyEvent) -> String {
    if key.code == KeyCode::BackTab {
        key.code = KeyCode::Tab;
        key.modifiers |= KeyModifiers::SHIFT;
    }
    if let KeyCode::Char(character) = key.code {
        if key.modifiers.contains(KeyModifiers::SHIFT)
            && character.is_ascii_lowercase()
        {
            key.code = KeyCode::Char(character.to_ascii_uppercase());
        }
        if let KeyCode::Char(character) = key.code
            && (character.is_uppercase() || character.is_ascii_punctuation())
        {
            key.modifiers.remove(KeyModifiers::SHIFT);
        }
    }
    let mut text = String::new();
    for (flag, name) in [
        (KeyModifiers::CONTROL, "Ctrl+"),
        (KeyModifiers::ALT, "Alt+"),
        (KeyModifiers::SHIFT, "Shift+"),
    ] {
        if key.modifiers.contains(flag) {
            text.push_str(name);
        }
    }
    text.push_str(&match key.code {
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char('+') => "Plus".into(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"),
    });
    text
}

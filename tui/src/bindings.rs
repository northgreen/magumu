use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use next_agent::{Error, Result};
use std::collections::{BTreeMap, HashMap};

/// Optional JSON map from a physical key to a semantic action. Unmapped keys
/// retain their defaults; overriding does not require a terminal-specific code.
#[derive(Clone, Default)]
pub struct Bindings(HashMap<(KeyCode, KeyModifiers), KeyEvent>);
impl Bindings {
    pub fn parse(text: &str) -> Result<Self> {
        let values: BTreeMap<String, String> = serde_json::from_str(text)?;
        let mut bindings = HashMap::new();
        for (key, action) in values {
            let target = match action.as_str() {
                "send" => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                "newline" => KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
                "cancel" => KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                "quit" => KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
                "agents" => KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT),
                "tasks" => KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT),
                "inbox" => KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT),
                "runtime" => KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT),
                "palette" => KeyEvent::new(KeyCode::F(9), KeyModifiers::NONE),
                _ => return Err(Error::Configuration(format!("unknown key action {action}"))),
            };
            let key = parse_key(&key)?;
            if bindings.insert((key.code, key.modifiers), target).is_some() {
                return Err(Error::Configuration("duplicate key binding".into()));
            }
        }
        Ok(Self(bindings))
    }
    pub fn map(&self, key: KeyEvent) -> KeyEvent {
        self.0
            .get(&(key.code, key.modifiers))
            .copied()
            .unwrap_or(key)
    }
}
pub(crate) fn parse_key(text: &str) -> Result<KeyEvent> {
    let mut modifiers = KeyModifiers::NONE;
    let mut parts = text.split('+').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            let code = match part {
                "Enter" => KeyCode::Enter,
                "Tab" => KeyCode::Tab,
                "Esc" => KeyCode::Esc,
                v if v.starts_with('F') => KeyCode::F(
                    v[1..]
                        .parse()
                        .map_err(|_| Error::Configuration("invalid F key".into()))?,
                ),
                v if v.chars().count() == 1 => KeyCode::Char(v.chars().next().unwrap()),
                _ => return Err(Error::Configuration(format!("invalid key {text}"))),
            };
            return Ok(KeyEvent::new(code, modifiers));
        }
        modifiers |= match part {
            "Ctrl" => KeyModifiers::CONTROL,
            "Alt" => KeyModifiers::ALT,
            "Shift" => KeyModifiers::SHIFT,
            _ => return Err(Error::Configuration(format!("invalid modifier {part}"))),
        };
    }
    Err(Error::Configuration("empty key".into()))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_view_actions_target_alt_digit_shortcuts() {
        let bindings = Bindings::parse(
            r#"{"Ctrl+a":"agents","Ctrl+t":"tasks","Ctrl+i":"inbox","Ctrl+r":"runtime"}"#,
        )
        .unwrap();
        for (physical, digit) in [('a', '1'), ('t', '2'), ('i', '3'), ('r', '4')] {
            assert_eq!(
                bindings.map(KeyEvent::new(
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
    }
}

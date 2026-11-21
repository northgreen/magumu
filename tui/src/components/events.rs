//! 终端事件的稳定协议，不传Crossterm布局或位标记的实现值
use composition_compat::{ComponentValue, Error, Result};
use crossterm::event::*;

#[derive(ComponentValue)]
#[component_value(name = "ui.input.modifiers", version = 2)]
pub struct Modifiers {
    shift: bool,
    control: bool,
    alt: bool,
    super_key: bool,
    hyper: bool,
    meta: bool,
}
impl From<KeyModifiers> for Modifiers {
    fn from(value: KeyModifiers) -> Self {
        Self {
            shift: value.contains(KeyModifiers::SHIFT),
            control: value.contains(KeyModifiers::CONTROL),
            alt: value.contains(KeyModifiers::ALT),
            super_key: value.contains(KeyModifiers::SUPER),
            hyper: value.contains(KeyModifiers::HYPER),
            meta: value.contains(KeyModifiers::META),
        }
    }
}
impl From<Modifiers> for KeyModifiers {
    fn from(value: Modifiers) -> Self {
        let mut flags = Self::NONE;
        for (enabled, flag) in [
            (value.shift, Self::SHIFT),
            (value.control, Self::CONTROL),
            (value.alt, Self::ALT),
            (value.super_key, Self::SUPER),
            (value.hyper, Self::HYPER),
            (value.meta, Self::META),
        ] {
            if enabled {
                flags |= flag;
            }
        }
        flags
    }
}
macro_rules! named_codes {
    ($name:ident, $native:ident, $identity:literal, $($variant:ident),+ $(,)?) => {
        #[derive(ComponentValue)]
        #[component_value(name = $identity, version = 2)]
        pub enum $name { $($variant),+ }
        impl From<$native> for $name {
            fn from(value: $native) -> Self {
                match value { $($native::$variant => Self::$variant),+ }
            }
        }
        impl From<$name> for $native {
            fn from(value: $name) -> Self {
                match value { $($name::$variant => Self::$variant),+ }
            }
        }
    };
}
named_codes!(
    Media,
    MediaKeyCode,
    "ui.input.media",
    Play,
    Pause,
    PlayPause,
    Reverse,
    Stop,
    FastForward,
    Rewind,
    TrackNext,
    TrackPrevious,
    Record,
    LowerVolume,
    RaiseVolume,
    MuteVolume,
);
named_codes!(
    Modifier,
    ModifierKeyCode,
    "ui.input.modifier",
    LeftShift,
    LeftControl,
    LeftAlt,
    LeftSuper,
    LeftHyper,
    LeftMeta,
    RightShift,
    RightControl,
    RightAlt,
    RightSuper,
    RightHyper,
    RightMeta,
    IsoLevel3Shift,
    IsoLevel5Shift,
);
named_codes!(
    KeyKind,
    KeyEventKind,
    "ui.input.key_kind",
    Press,
    Repeat,
    Release
);
named_codes!(
    Button,
    MouseButton,
    "ui.input.mouse_button",
    Left,
    Right,
    Middle
);

macro_rules! key_codes {
    ($($variant:ident),+ $(,)?) => {
        #[derive(ComponentValue)]
        #[component_value(name = "ui.input.key_code", version = 2)]
        pub enum Code {
            $($variant),+,
            Character(u32),
            Function(u8),
            Media(Media),
            Modifier(Modifier),
        }
        impl From<KeyCode> for Code {
            fn from(value: KeyCode) -> Self {
                match value {
                    $(KeyCode::$variant => Self::$variant),+,
                    KeyCode::Char(value) => Self::Character(value.into()),
                    KeyCode::F(value) => Self::Function(value),
                    KeyCode::Media(value) => Self::Media(value.into()),
                    KeyCode::Modifier(value) => Self::Modifier(value.into()),
                }
            }
        }
        impl TryFrom<Code> for KeyCode {
            type Error = Error;
            fn try_from(value: Code) -> Result<Self> {
                Ok(match value {
                    $(Code::$variant => Self::$variant),+,
                    Code::Character(value) => Self::Char(char::from_u32(value)
                        .ok_or(Error::ValueType("Unicode scalar key"))?),
                    Code::Function(value) => Self::F(value),
                    Code::Media(value) => Self::Media(value.into()),
                    Code::Modifier(value) => Self::Modifier(value.into()),
                })
            }
        }
    };
}
key_codes!(
    Backspace,
    Enter,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    Delete,
    Insert,
    Null,
    Esc,
    CapsLock,
    ScrollLock,
    NumLock,
    PrintScreen,
    Pause,
    Menu,
    KeypadBegin,
);

#[derive(ComponentValue)]
#[component_value(name = "ui.input.key", version = 2)]
pub struct Key {
    code: Code,
    modifiers: Modifiers,
    kind: KeyKind,
    keypad: bool,
    caps_lock: bool,
    num_lock: bool,
}
impl From<KeyEvent> for Key {
    fn from(value: KeyEvent) -> Self {
        Self {
            code: value.code.into(),
            modifiers: value.modifiers.into(),
            kind: value.kind.into(),
            keypad: value.state.contains(KeyEventState::KEYPAD),
            caps_lock: value.state.contains(KeyEventState::CAPS_LOCK),
            num_lock: value.state.contains(KeyEventState::NUM_LOCK),
        }
    }
}
impl Key {
    pub(super) fn checked(event: KeyEvent) -> Result<Self> {
        check_modifiers(event.modifiers)?;
        if event.state.bits() & !KeyEventState::all().bits() != 0 {
            return Err(Error::ValueType("known key state flags"));
        }
        Ok(event.into())
    }
}
fn check_modifiers(modifiers: KeyModifiers) -> Result<()> {
    if modifiers.bits() & !KeyModifiers::all().bits() != 0 {
        return Err(Error::ValueType("known key modifiers"));
    }
    Ok(())
}
impl TryFrom<Key> for KeyEvent {
    type Error = Error;
    fn try_from(value: Key) -> Result<Self> {
        let mut state = KeyEventState::NONE;
        for (enabled, flag) in [
            (value.keypad, KeyEventState::KEYPAD),
            (value.caps_lock, KeyEventState::CAPS_LOCK),
            (value.num_lock, KeyEventState::NUM_LOCK),
        ] {
            if enabled {
                state |= flag;
            }
        }
        Ok(Self::new_with_kind_and_state(
            value.code.try_into()?,
            value.modifiers.into(),
            value.kind.into(),
            state,
        ))
    }
}
#[derive(ComponentValue)]
#[component_value(name = "ui.input.mouse_kind", version = 2)]
pub enum MouseKind {
    Down(Button),
    Up(Button),
    Drag(Button),
    Moved,
    ScrollDown,
    ScrollUp,
    ScrollLeft,
    ScrollRight,
}
#[derive(ComponentValue)]
#[component_value(name = "ui.input.mouse", version = 2)]
pub struct Mouse {
    kind: MouseKind,
    column: u16,
    row: u16,
    modifiers: Modifiers,
}
impl From<MouseEvent> for Mouse {
    fn from(value: MouseEvent) -> Self {
        let kind = match value.kind {
            MouseEventKind::Down(button) => MouseKind::Down(button.into()),
            MouseEventKind::Up(button) => MouseKind::Up(button.into()),
            MouseEventKind::Drag(button) => MouseKind::Drag(button.into()),
            MouseEventKind::Moved => MouseKind::Moved,
            MouseEventKind::ScrollDown => MouseKind::ScrollDown,
            MouseEventKind::ScrollUp => MouseKind::ScrollUp,
            MouseEventKind::ScrollLeft => MouseKind::ScrollLeft,
            MouseEventKind::ScrollRight => MouseKind::ScrollRight,
        };
        Self {
            kind,
            column: value.column,
            row: value.row,
            modifiers: value.modifiers.into(),
        }
    }
}
impl Mouse {
    pub(super) fn checked(event: MouseEvent) -> Result<Self> {
        check_modifiers(event.modifiers)?;
        Ok(event.into())
    }
}
impl From<Mouse> for MouseEvent {
    fn from(value: Mouse) -> Self {
        let kind = match value.kind {
            MouseKind::Down(button) => MouseEventKind::Down(button.into()),
            MouseKind::Up(button) => MouseEventKind::Up(button.into()),
            MouseKind::Drag(button) => MouseEventKind::Drag(button.into()),
            MouseKind::Moved => MouseEventKind::Moved,
            MouseKind::ScrollDown => MouseEventKind::ScrollDown,
            MouseKind::ScrollUp => MouseEventKind::ScrollUp,
            MouseKind::ScrollLeft => MouseEventKind::ScrollLeft,
            MouseKind::ScrollRight => MouseEventKind::ScrollRight,
        };
        Self {
            kind,
            column: value.column,
            row: value.row,
            modifiers: value.modifiers.into(),
        }
    }
}

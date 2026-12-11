//! Encode host events for the guest terminal, never for the host stdout.
use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
pub(super) fn key(key: KeyEvent, screen: &vt100::Screen) -> Option<Vec<u8>> {
    let app = screen.application_cursor();
    let code = match key.code {
        KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
            let c = c.to_ascii_lowercase();
            let byte = match c {
                '@' | ' ' => 0,
                'a'..='z' => c as u8 - b'a' + 1,
                '['..='_' => c as u8 - b'[' + 27,
                '4'..='7' => c as u8 - b'4' + 28,
                '?' => 127,
                _ => return None,
            };
            vec![byte]
        }
        KeyCode::Char(c) => c.to_string().into_bytes(),
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace => vec![127],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![27],
        KeyCode::Up
        | KeyCode::Down
        | KeyCode::Right
        | KeyCode::Left
        | KeyCode::Home
        | KeyCode::End => {
            let tail = match key.code {
                KeyCode::Up => 'A',
                KeyCode::Down => 'B',
                KeyCode::Right => 'C',
                KeyCode::Left => 'D',
                KeyCode::Home => 'H',
                _ => 'F',
            };
            let modifiers = 1
                + u8::from(key.modifiers.contains(KeyModifiers::SHIFT))
                + 2 * u8::from(key.modifiers.contains(KeyModifiers::ALT))
                + 4 * u8::from(key.modifiers.contains(KeyModifiers::CONTROL));
            if modifiers > 1 {
                format!("\x1b[1;{modifiers}{tail}").into_bytes()
            } else {
                format!("\x1b{}{tail}", if app { 'O' } else { '[' })
                    .into_bytes()
            }
        }
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::F(n @ 1..=4) => vec![27, b'O', b'P' + n - 1],
        KeyCode::F(n @ 5..=12) => format!(
            "\x1b[{}~",
            [15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]
        )
        .into_bytes(),
        _ => return None,
    };
    if key.modifiers.contains(KeyModifiers::ALT)
        && matches!(key.code, KeyCode::Char(_))
    {
        Some([vec![27], code].concat())
    } else {
        Some(code)
    }
}
pub(super) fn paste(text: String, screen: &vt100::Screen) -> Vec<u8> {
    if screen.bracketed_paste() {
        // A guest cannot terminate the bracket early through a pasted escape.
        format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes()
    } else {
        text.into_bytes()
    }
}
pub(super) fn mouse(
    event: MouseEvent,
    x: u16,
    y: u16,
    screen: &vt100::Screen,
) -> Option<Vec<u8>> {
    use vt100::{MouseProtocolEncoding as Encoding, MouseProtocolMode as Mode};
    let mode = screen.mouse_protocol_mode();
    if mode == Mode::None {
        return None;
    }
    if matches!(event.kind, MouseEventKind::Moved) && mode != Mode::AnyMotion {
        return None;
    }
    if matches!(event.kind, MouseEventKind::Drag(_)) && mode == Mode::Press {
        return None;
    }
    let button = |b| match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, release) = match event.kind {
        MouseEventKind::Down(b) => (button(b), false),
        MouseEventKind::Up(b) => (button(b), true),
        MouseEventKind::Drag(b) => (button(b) + 32, false),
        MouseEventKind::Moved => (35, false),
        MouseEventKind::ScrollUp => (64, false),
        MouseEventKind::ScrollDown => (65, false),
        MouseEventKind::ScrollLeft => (66, false),
        MouseEventKind::ScrollRight => (67, false),
    };
    code += 4 * u16::from(event.modifiers.contains(KeyModifiers::SHIFT))
        + 8 * u16::from(event.modifiers.contains(KeyModifiers::ALT))
        + 16 * u16::from(event.modifiers.contains(KeyModifiers::CONTROL));
    if screen.mouse_protocol_encoding() == Encoding::Sgr {
        return Some(
            format!(
                "\x1b[<{code};{};{}{}",
                x + 1,
                y + 1,
                if release { 'm' } else { 'M' }
            )
            .into_bytes(),
        );
    }
    if release {
        code = 3;
    }
    if screen.mouse_protocol_encoding() == Encoding::Utf8 {
        let mut bytes = vec![27, b'[', b'M', code as u8 + 32];
        for value in [x, y] {
            bytes.extend(
                char::from_u32(u32::from(value) + 33)?
                    .to_string()
                    .as_bytes(),
            );
        }
        return Some(bytes);
    }
    if x > 222 || y > 222 {
        return None;
    }
    Some(vec![
        27,
        b'[',
        b'M',
        code as u8 + 32,
        x as u8 + 33,
        y as u8 + 33,
    ])
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn any_motion_preserves_every_position_and_modifier() {
        let mut parser = vt100::Parser::new(24, 80, 0);
        parser.process(b"\x1b[?1003h\x1b[?1006h");
        for x in 0..80 {
            let event = MouseEvent {
                kind: MouseEventKind::Moved,
                column: x,
                row: 3,
                modifiers: KeyModifiers::NONE,
            };
            assert_eq!(
                mouse(event, x, 3, parser.screen()).unwrap(),
                format!("\x1b[<35;{};4M", x + 1).into_bytes()
            );
        }
        parser.process(b"\x1b[?1003l\x1b[?1002h");
        let event = MouseEvent {
            kind: MouseEventKind::Moved,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        };
        assert!(mouse(event, 1, 1, parser.screen()).is_none());
    }
}

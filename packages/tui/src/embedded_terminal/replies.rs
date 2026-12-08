//! Device replies are sent to the guest PTY; clipboard callbacks retain deny-by-default.
#[derive(Default)]
pub(super) struct Replies(pub Vec<u8>);
impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if self.0.len() >= 4096 {
            return;
        }
        let parameter =
            params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let response = match (i1, c, parameter) {
            (None, 'n', 5) => "\x1b[0n".to_owned(),
            (None, 'n', 6) => {
                let (row, col) = screen.cursor_position();
                format!("\x1b[{};{}R", row + 1, col + 1)
            }
            (None, 'c', 0) => "\x1b[?1;2c".to_owned(),
            (Some(b'>'), 'c', 0) => "\x1b[>0;1;0c".to_owned(),
            _ => return,
        };
        if self.0.len() + response.len() <= 4096 {
            self.0.extend(response.as_bytes());
        }
    }
}

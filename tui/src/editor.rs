use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Cursor is a UTF-8 byte boundary. Movement/deletion use grapheme clusters.
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.editor.state", version = 2)]
pub struct Editor {
    pub text: String,
    pub cursor: usize,
    pub history: Vec<String>,
    pub history_index: Option<usize>,
}
impl Editor {
    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.history_index = None;
    }
    pub fn left(&mut self) {
        self.cursor = self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    pub fn right(&mut self) {
        if let Some(g) = self.text[self.cursor..].graphemes(true).next() {
            self.cursor += g.len();
        }
    }
    pub fn backspace(&mut self) {
        let end = self.cursor;
        self.left();
        self.text.replace_range(self.cursor..end, "");
    }
    pub fn delete(&mut self) {
        let start = self.cursor;
        self.right();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }
    pub fn home(&mut self) {
        self.cursor = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
    }
    pub fn end(&mut self) {
        self.cursor += self.text[self.cursor..]
            .find('\n')
            .unwrap_or(self.text.len() - self.cursor);
    }
    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() {
            self.history.push(text.clone());
        }
        self.cursor = 0;
        self.history_index = None;
        text
    }
    pub fn previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = self
            .history_index
            .unwrap_or(self.history.len())
            .saturating_sub(1);
        self.history_index = Some(index);
        self.text = self.history[index].clone();
        self.cursor = self.text.len();
    }
    pub fn next_history(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.history.len() {
            self.history_index = Some(index + 1);
            self.text = self.history[index + 1].clone();
        } else {
            self.history_index = None;
            self.text.clear();
        }
        self.cursor = self.text.len();
    }
    pub fn vertical(&mut self, down: bool) {
        let start = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let column = self.text[start..self.cursor].graphemes(true).count();
        let target = if down {
            let Some(end) = self.text[self.cursor..]
                .find('\n')
                .map(|i| self.cursor + i + 1)
            else {
                return;
            };
            end
        } else {
            if start == 0 {
                return;
            }
            self.text[..start - 1]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0)
        };
        self.cursor = target;
        for _ in 0..column {
            if self.text[self.cursor..].starts_with('\n') || self.cursor == self.text.len() {
                break;
            }
            self.right();
        }
    }
    pub fn position(&self, width: usize) -> (usize, usize) {
        let (lines, col) = wrap(&self.text[..self.cursor], width);
        (col, lines.len() - 1)
    }
    pub fn wrapped_lines(&self, width: usize) -> Vec<String> {
        wrap(&self.text, width).0
    }
}
fn wrap(text: &str, width: usize) -> (Vec<String>, usize) {
    let width = width.max(1);
    let mut lines = vec![String::new()];
    let mut col = 0;
    for grapheme in text.graphemes(true) {
        if grapheme == "\n" {
            lines.push(String::new());
            col = 0;
            continue;
        }
        let visible = if grapheme == "\t" {
            "    "
        } else if grapheme.chars().any(char::is_control) || grapheme.width() > width {
            "�"
        } else {
            grapheme
        };
        for part in visible.graphemes(true) {
            let w = part.width();
            if col + w > width {
                lines.push(String::new());
                col = 0;
            }
            lines.last_mut().unwrap().push_str(part);
            col += w;
        }
    }
    if col == width {
        lines.push(String::new());
        col = 0;
    }
    (lines, col)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_paste_and_deletion() {
        let mut e = Editor::default();
        e.insert("中文👨‍👩‍👧\nhello");
        e.home();
        e.backspace();
        assert!(e.text.contains("👨‍👩‍👧hello"));
        e.home();
        e.right();
        e.delete();
        assert!(e.text.starts_with("中👨"));
        assert!(e.text.is_char_boundary(e.cursor));
    }
    #[test]
    fn multiline_cursor_and_history() {
        let mut e = Editor::default();
        e.insert("ab\n中");
        assert_eq!(e.position(8), (2, 1));
        let s = e.take();
        assert_eq!(s, "ab\n中");
        e.previous();
        assert_eq!(e.text, s);
        e.next_history();
        assert!(e.text.is_empty());
    }
}

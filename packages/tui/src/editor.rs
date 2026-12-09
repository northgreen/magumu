//! 共享草稿与字素编辑；光标缓存采用UTF-8字节偏移，绘制与定位共用硬折行规则
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// 拥有型草稿与提交历史；cursor须为UTF-8边界，移动/删除按字素簇执行
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.editor.state", version = 2)]
pub struct Editor {
    /// 当前草稿原文
    pub text: String,
    /// 当前光标的UTF-8字节位置
    pub cursor: usize,
    /// 已明确提交的非空原文，不由历史导航改写
    pub history: Vec<String>,
    /// 正在查看的历史索引；None表示当前草稿
    pub history_index: Option<usize>,
}
impl Editor {
    /// 在合法光标边界插入原文并退出历史导航；不在此清理终端控制字符
    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.history_index = None;
    }
    /// 左移一个字素簇，到起点时保持不变
    pub fn left(&mut self) {
        self.cursor = self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    /// 右移一个字素簇，到结尾时保持不变
    pub fn right(&mut self) {
        if let Some(g) = self.text[self.cursor..].graphemes(true).next() {
            self.cursor += g.len();
        }
    }
    /// 删除光标前一个字素簇；可删除换行并合并逻辑行
    pub fn backspace(&mut self) {
        let end = self.cursor;
        self.left();
        self.text.replace_range(self.cursor..end, "");
    }
    /// 删除光标后一个字素簇并保持原字节位置
    pub fn delete(&mut self) {
        let start = self.cursor;
        self.right();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }
    /// 移到当前逻辑行起点，不按屏幕折行定位
    pub fn home(&mut self) {
        self.cursor = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
    }
    /// 移到当前逻辑行末尾或文本结尾
    pub fn end(&mut self) {
        self.cursor += self.text[self.cursor..]
            .find('\n')
            .unwrap_or(self.text.len() - self.cursor);
    }
    /// 取走完整原文并清空草稿；非空白提交追加历史，返回值不trim
    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() {
            self.history.push(text.clone());
        }
        self.cursor = 0;
        self.history_index = None;
        text
    }
    /// 查看更早的提交历史并将光标置尾；无历史时保持不变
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
    /// 查看较新的历史；越过最后项时回到空草稿，不修改历史记录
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
    /// 按字素列移到相邻逻辑行，目标较短则停行尾；down为true表示下移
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
            if self.text[self.cursor..].starts_with('\n')
                || self.cursor == self.text.len()
            {
                break;
            }
            self.right();
        }
    }
    /// 按终端列宽返回零起点(列, 屏幕行)；width为零按1处理
    pub fn position(&self, width: usize) -> (usize, usize) {
        let (lines, col) = wrap(&self.text[..self.cursor], width);
        // 下一字素可能整体移到下一屏幕行；插入点跟随该字素的实际位置。
        let next_width = self.text[self.cursor..]
            .graphemes(true)
            .next()
            .filter(|next| *next != "\n")
            .map(|next| {
                if next == "\t"
                    || next.chars().any(char::is_control)
                    || next.width() > width.max(1)
                {
                    1
                } else {
                    next.width()
                }
            })
            .unwrap_or(0);
        if col + next_width > width.max(1) {
            return (0, lines.len());
        }
        (col, lines.len() - 1)
    }
    /// 按同一定位规则硬折行；制表显示四空格，非法/超宽字素显示替换符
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
        } else if grapheme.chars().any(char::is_control)
            || grapheme.width() > width
        {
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

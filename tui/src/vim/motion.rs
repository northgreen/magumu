//! 字素运动及操作范围；全部位置都是原文 UTF-8 字节偏移。
use crate::Editor;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn next(text: &str, at: usize) -> usize {
    at + text[at..].graphemes(true).next().map_or(0, str::len)
}
pub(super) fn previous(text: &str, at: usize) -> usize {
    text[..at]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |p| p.0)
}
pub(super) fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |p| p + 1)
}
pub(super) fn line_end(text: &str, at: usize) -> usize {
    at + text[at..].find('\n').unwrap_or(text.len() - at)
}
pub(super) fn clamp(editor: &mut Editor) {
    let end = line_end(&editor.text, editor.cursor);
    if editor.cursor == end && end > line_start(&editor.text, end) {
        editor.cursor = previous(&editor.text, end);
    }
}
fn class(text: &str, at: usize) -> u8 {
    let g = text[at..].graphemes(true).next().unwrap_or(" ");
    if g.chars().all(char::is_whitespace) {
        0
    } else if g
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        1
    } else {
        2
    }
}
fn word(text: &str, mut at: usize, key: char) -> usize {
    if key == 'b' {
        at = previous(text, at);
        while at > 0 && class(text, at) == 0 {
            at = previous(text, at);
        }
        let kind = class(text, at);
        while at > 0 && class(text, previous(text, at)) == kind {
            at = previous(text, at);
        }
    } else if key == 'w' {
        let kind = class(text, at);
        while at < text.len() && class(text, at) == kind {
            at = next(text, at);
        }
        while at < text.len() && class(text, at) == 0 {
            at = next(text, at);
        }
    } else {
        at = next(text, at);
        while at < text.len() && class(text, at) == 0 {
            at = next(text, at);
        }
        let kind = class(text, at);
        while at < text.len()
            && next(text, at) < text.len()
            && class(text, next(text, at)) == kind
        {
            at = next(text, at);
        }
    }
    at
}
/// 未知动作返回 false；G/gg 的计数由调用者区分。
pub(super) fn apply(editor: &mut Editor, key: char, count: usize) -> bool {
    if key == '$' {
        for _ in 1..count {
            editor.vertical(true);
        }
        editor.end();
        clamp(editor);
        return true;
    }
    if !"hjklwbe0^$gG".contains(key) {
        return false;
    }
    for _ in 0..count {
        match key {
            'h' => {
                if editor.cursor > line_start(&editor.text, editor.cursor) {
                    editor.left();
                }
            }
            'l' => {
                if editor.cursor < line_end(&editor.text, editor.cursor) {
                    editor.right();
                }
            }
            'j' | 'k' => editor.vertical(key == 'j'),
            'w' | 'b' | 'e' => {
                editor.cursor = word(&editor.text, editor.cursor, key)
            }
            '0' => editor.home(),
            '^' => {
                editor.home();
                while editor.cursor < line_end(&editor.text, editor.cursor)
                    && class(&editor.text, editor.cursor) == 0
                {
                    editor.right();
                }
            }
            '$' => {
                editor.end();
                clamp(editor);
            }
            'g' => editor.cursor = 0,
            'G' => editor.cursor = line_start(&editor.text, editor.text.len()),
            _ => unreachable!(),
        }
    }
    true
}
pub(super) fn absolute_line(editor: &mut Editor, count: usize) {
    editor.cursor = 0;
    for _ in 1..count {
        editor.vertical(true);
    }
    editor.home();
}
pub(super) fn lines(editor: &Editor, count: usize) -> std::ops::Range<usize> {
    let start = line_start(&editor.text, editor.cursor);
    let mut end = start;
    for _ in 0..count {
        end = line_end(&editor.text, end);
        if end < editor.text.len() {
            end += 1;
        }
    }
    start..end
}
pub(super) fn change_word(text: &str, mut at: usize, count: usize) -> usize {
    for _ in 1..count {
        at = word(text, at, 'w');
    }
    let kind = class(text, at);
    while at < text.len() {
        let following = next(text, at);
        if following == text.len() || class(text, following) != kind {
            break;
        }
        at = following;
    }
    at
}

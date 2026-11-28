//! 模态动作执行；物理键位解析、安全动作与候选优先级属于宿主。
use super::{Input, Mode, Operator, State, motion, undo::Undo};
use crate::Editor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl State {
    /// 返回 true 只表示明确提交；字素操作始终修改唯一 Editor。
    pub(super) fn feed(&mut self, editor: &mut Editor, undo: &mut Undo, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('.') && self.mode == Mode::Normal {
            self.repeat(editor, undo);
            return false;
        }
        if !self.replay && self.recording.len() < 65536 {
            self.recording.push(Input::Key(key));
        }
        let submit = self.step(editor, undo, key);
        if self.mode == Mode::Normal && self.pending.is_none() && !self.goto && self.count == 0 {
            self.finish();
        }
        submit
    }
    pub(super) fn paste(&mut self, editor: &mut Editor, undo: &mut Undo, text: &str) {
        undo.split();
        editor.insert(text);
        self.changed = true;
        if !self.replay {
            self.recording.push(Input::Paste(text.into()));
        }
        self.reset_pending();
        if self.mode != Mode::Insert {
            self.finish();
        }
    }
    fn repeat(&mut self, editor: &mut Editor, undo: &mut Undo) {
        let count = self.count.max(1);
        self.reset_pending();
        self.recording.clear();
        self.replay = true;
        for _ in 0..count {
            for input in self.last.clone() {
                match input {
                    Input::Key(key) => {
                        self.feed(editor, undo, key);
                    }
                    Input::Paste(text) => self.paste(editor, undo, &text),
                }
            }
        }
        self.replay = false;
        self.changed = false;
    }
    fn step(&mut self, e: &mut Editor, undo: &mut Undo, key: KeyEvent) -> bool {
        if key.code == KeyCode::Esc {
            if self.mode == Mode::Insert {
                e.left();
            }
            self.mode = Mode::Normal;
            self.reset_pending();
            undo.split();
            motion::clamp(e);
            return false;
        }
        if self.mode == Mode::Insert {
            return self.insert(e, key);
        }
        motion::clamp(e);
        if key.code == KeyCode::Enter {
            return true;
        }
        if key.code == KeyCode::Char('r') && key.modifiers.contains(KeyModifiers::CONTROL) {
            for _ in 0..self.take_count() {
                undo.restore(e, true);
            }
            motion::clamp(e);
            return false;
        }
        let KeyCode::Char(c) = key.code else {
            return false;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        self.normal(e, undo, c);
        false
    }
    fn insert(&mut self, e: &mut Editor, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                e.insert(&c.to_string());
                self.changed = true;
            }
            KeyCode::Enter => {
                e.insert("\n");
                self.changed = true;
            }
            KeyCode::Backspace => {
                e.backspace();
                self.changed = true;
            }
            KeyCode::Delete => {
                e.delete();
                self.changed = true;
            }
            KeyCode::Left => e.left(),
            KeyCode::Right => e.right(),
            KeyCode::Up => e.vertical(false),
            KeyCode::Down => e.vertical(true),
            KeyCode::Home => e.home(),
            KeyCode::End => e.end(),
            _ => {}
        }
        false
    }
    fn take_count(&mut self) -> usize {
        std::mem::take(&mut self.count).max(1)
    }
    fn normal(&mut self, e: &mut Editor, undo: &mut Undo, c: char) {
        if c.is_ascii_digit() && (c != '0' || self.count > 0) {
            self.count = (self.count.saturating_mul(10) + (c as usize - '0' as usize)).min(10000);
            return;
        }
        if c == 'g' && !self.goto {
            self.goto = true;
            return;
        }
        let had_count = self.count > 0;
        let count = self.take_count();
        let goto = std::mem::take(&mut self.goto);
        if goto && c != 'g' {
            self.reset_pending();
            return;
        }
        if let Some(op) = self.pending.take() {
            self.operator(e, op, c, count);
            return;
        }
        if "dcy".contains(c) {
            if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                let range = self.selection(e);
                self.operate(e, c, range, self.mode == Mode::VisualLine);
            } else {
                self.pending = Some(Operator { key: c, count });
            }
            return;
        }
        if c == 'G' && had_count || c == 'g' {
            e.cursor = 0;
            for _ in 1..count {
                e.vertical(true);
            }
            return;
        }
        if motion::apply(e, c, count) {
            return;
        }
        self.command(e, undo, c, count);
    }
    fn command(&mut self, e: &mut Editor, undo: &mut Undo, c: char, count: usize) {
        match c {
            'i' | 'a' | 'I' | 'A' | 'o' | 'O' => {
                match c {
                    'a' => e.right(),
                    'I' => {
                        motion::apply(e, '^', 1);
                    }
                    'A' => e.end(),
                    'o' => {
                        e.end();
                        e.insert("\n");
                        self.changed = true;
                    }
                    'O' => {
                        e.home();
                        e.insert("\n");
                        e.left();
                        self.changed = true;
                    }
                    _ => {}
                }
                undo.split();
                self.mode = Mode::Insert;
            }
            'v' | 'V' => {
                let target = if c == 'v' {
                    Mode::Visual
                } else {
                    Mode::VisualLine
                };
                if self.mode == target {
                    self.mode = Mode::Normal;
                } else {
                    self.anchor = e.cursor;
                    self.mode = target;
                }
            }
            'x' => {
                let start = e.cursor;
                for _ in 0..count {
                    if e.cursor < motion::line_end(&e.text, e.cursor) {
                        e.right();
                    }
                }
                self.operate(e, 'd', start..e.cursor, false);
            }
            'p' | 'P' => self.put(e, c == 'p', count),
            'u' => {
                for _ in 0..count {
                    undo.restore(e, false);
                }
                motion::clamp(e);
            }
            _ => self.reset_pending(),
        }
    }
    fn operator(&mut self, e: &mut Editor, op: Operator, c: char, count: usize) {
        let count = op.count.saturating_mul(count).min(10000);
        if c == op.key {
            self.operate(e, op.key, motion::lines(e, count), true);
            return;
        }
        let start = e.cursor;
        if !motion::apply(e, c, count) {
            return;
        }
        let end = e.cursor;
        e.cursor = start;
        let linewise = matches!(c, 'j' | 'k' | 'g' | 'G');
        let mut range = start.min(end)..start.max(end);
        if linewise {
            range.start = motion::line_start(&e.text, range.start);
            range.end = motion::line_end(&e.text, range.end);
            if range.end < e.text.len() {
                range.end += 1;
            }
        } else if matches!(c, 'e' | '$') {
            range.end = motion::next(&e.text, range.end);
        }
        self.operate(e, op.key, range, linewise);
    }
    fn selection(&self, e: &Editor) -> std::ops::Range<usize> {
        let mut start = self.anchor.min(e.cursor).min(e.text.len());
        let mut end = self.anchor.max(e.cursor).min(e.text.len());
        if self.mode == Mode::VisualLine {
            start = motion::line_start(&e.text, start);
            end = motion::line_end(&e.text, end);
            if end < e.text.len() {
                end += 1;
            }
        } else {
            end = motion::next(&e.text, end);
        }
        start..end
    }
    fn operate(&mut self, e: &mut Editor, op: char, range: std::ops::Range<usize>, lines: bool) {
        self.register = e.text[range.clone()].into();
        self.linewise = lines;
        e.cursor = range.start;
        if op != 'y' {
            let replacement = if op == 'c' && lines && range.end < e.text.len() {
                "\n"
            } else {
                ""
            };
            e.text.replace_range(range, replacement);
            e.history_index = None;
            self.changed = true;
        }
        self.mode = if op == 'c' {
            Mode::Insert
        } else {
            Mode::Normal
        };
        if op != 'c' {
            motion::clamp(e);
        }
    }
    fn put(&mut self, e: &mut Editor, after: bool, count: usize) {
        if self.register.is_empty() {
            return;
        }
        if self.register.len().saturating_mul(count) > 8 * 1024 * 1024 {
            return;
        }
        if self.linewise {
            if after {
                e.end();
                if e.cursor < e.text.len() {
                    e.right();
                } else {
                    e.insert("\n");
                }
            } else {
                e.home();
            }
        } else if after && e.cursor < motion::line_end(&e.text, e.cursor) {
            e.right();
        }
        let start = e.cursor;
        for _ in 0..count {
            e.insert(&self.register);
            if self.linewise && !self.register.ends_with('\n') {
                e.insert("\n");
            }
        }
        e.cursor = start;
        motion::clamp(e);
        self.changed = true;
    }
}

//! 可替换本地 Vim 常用子集；Window 持模式，Buffer 持正文和撤销。
pub(crate) mod completion;
mod engine;
mod integration;
mod motion;
pub(crate) mod paint;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_final;
#[cfg(test)]
mod tests_latency;
#[cfg(test)]
mod tests_more;
#[cfg(test)]
mod tests_transactions;
pub(crate) mod undo;
use crossterm::event::KeyEvent;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Normal,
    Insert,
    Visual,
    VisualLine,
}
#[derive(Clone, Default)]
pub(crate) struct Register {
    pub(crate) text: String,
    pub(crate) linewise: bool,
}
#[derive(Clone, Copy, Debug)]
struct Operator {
    key: char,
    count: usize,
}
#[derive(Clone)]
enum Input {
    Key(KeyEvent),
    Paste(String),
    Completed {
        left: usize,
        right: usize,
        text: String,
    },
}
/// 仅保存窗口交互状态；寄存器和点重复是操作记录，绝非正文或撤销副本。
#[derive(Clone, Default)]
pub(crate) struct State {
    pub(crate) mode: Mode,
    pending: Option<Operator>,
    count: usize,
    goto: bool,
    anchor: usize,
    register: String,
    linewise: bool,
    last: Vec<Input>,
    recording: Vec<Input>,
    changed: bool,
    replay: bool,
    insert_count: usize,
    insert_keys: Vec<Input>,
    error: Option<String>,
    pub(crate) revision: u64,
}
impl State {
    pub(crate) fn status(&self) -> String {
        let mode = match self.mode {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "VISUAL LINE",
        };
        let operator =
            self.pending.map_or(String::new(), |p| p.key.to_string());
        let count = if self.count == 0 {
            String::new()
        } else {
            self.count.to_string()
        };
        format!(
            "{mode} {operator}{count}{}",
            if self.goto { "g" } else { "" }
        )
    }
    fn reset_pending(&mut self) {
        self.pending = None;
        self.count = 0;
        self.goto = false;
    }
    fn finish(&mut self) {
        if self.changed && !self.replay {
            self.last = std::mem::take(&mut self.recording);
        }
        self.recording.clear();
        self.changed = false;
    }
}
pub(crate) use integration::{
    changes_text, copied, enabled, key, moved, paste, record, route, status,
    tracks, updated,
};

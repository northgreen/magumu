//! Buffer 独占撤销日志；窗口只提交事务归属，日志与正文具有同一生命周期。
use crate::{Editor, framework::WindowId};

#[derive(Clone)]
struct Snapshot {
    text: String,
    cursor: usize,
}
/// 撤销快照最多 128 项、8 MiB；重做与当前插入事务同样有界。
#[derive(Clone, Default)]
pub(crate) struct Undo {
    past: Vec<Snapshot>,
    future: Vec<Snapshot>,
    group: Option<WindowId>,
    restoring: bool,
}
impl Undo {
    pub(crate) fn completed(&mut self) {
        self.restoring = false;
    }
    pub(crate) fn split(&mut self) {
        self.group = None;
    }
    pub(crate) fn record(
        &mut self,
        text: String,
        cursor: usize,
        window: WindowId,
        insert: bool,
    ) {
        if std::mem::take(&mut self.restoring) {
            return;
        }
        self.future.clear();
        if self.group != Some(window) {
            self.past.push(Snapshot { text, cursor });
            self.trim();
        }
        self.group = insert.then_some(window);
    }
    fn trim(&mut self) {
        let mut size: usize = self.past.iter().map(|s| s.text.len()).sum();
        size += self.future.iter().map(|s| s.text.len()).sum::<usize>();
        while self.past.len() + self.future.len() > 128
            || size > 8 * 1024 * 1024
        {
            if !self.future.is_empty() {
                size -= self.future.remove(0).text.len();
                continue;
            }
            size -= self.past.remove(0).text.len();
        }
    }
    pub(crate) fn restore(&mut self, editor: &mut Editor, redo: bool) {
        self.split();
        let (from, to) = if redo {
            (&mut self.future, &mut self.past)
        } else {
            (&mut self.past, &mut self.future)
        };
        if let Some(snapshot) = from.pop() {
            to.push(Snapshot {
                text: std::mem::replace(&mut editor.text, snapshot.text),
                cursor: editor.cursor,
            });
            editor.cursor = snapshot.cursor.min(editor.text.len());
            editor.history_index = None;
            self.restoring = true;
        }
        self.trim();
    }
}

//! 只把拥有型正文、旧索引和几何键送计算池；Desktop与RefCell始终留在UI线程
use super::*;
use crate::components::document::NativeBlock;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};
type Key = (crate::framework::BufferId, u16, usize);
struct Job {
    key: Key,
    revision: u64,
    source: Arc<Vec<Line<'static>>>,
    blocks: Vec<NativeBlock>,
    wrapped: wrapped::WrappedLines,
    block_layout: blocks::BlockLayout,
}
impl Job {
    fn run(mut self) -> Self {
        let lines = if self.blocks.is_empty() {
            self.source.clone()
        } else {
            self.block_layout
                .update(self.revision, self.key.1, &self.blocks)
        };
        self.wrapped.update(self.revision, self.key.1, &lines);
        self
    }
}
/// 首次长历史排版、宽度改变和流式新增行均在计算池更新索引，输入可在等待期间继续处理
pub(crate) async fn prepare(state: &Rc<RefCell<Ui>>, area: Rect) -> next_agent::Result<()> {
    let geometry = state
        .borrow()
        .desktop
        .arrange(area)
        .into_iter()
        .map(|place| {
            (
                place.window,
                place.area,
                state
                    .borrow()
                    .desktop
                    .window(place.window)
                    .map(|window| (window.buffer, window.viewport.selection)),
            )
        })
        .collect::<Vec<_>>();
    let jobs = {
        let ui = state.borrow();
        let mut seen = BTreeSet::new();
        let mut jobs = Vec::new();
        for placement in ui.desktop.arrange(area) {
            let Some(window) = ui.desktop.window(placement.window) else {
                continue;
            };
            let Some(buffer) = ui.desktop.buffer(window.buffer) else {
                continue;
            };
            let content = &buffer.content;
            if content.pane.is_some()
                || matches!(
                    content.kind,
                    BufferKind::Header
                        | BufferKind::Status
                        | BufferKind::Candidates
                        | BufferKind::Agents
                        | BufferKind::Tasks
                        | BufferKind::Palette
                )
            {
                continue;
            }
            let width = placement
                .area
                .width
                .saturating_sub(if window.border { 2 } else { 0 })
                .max(1);
            let key = (window.buffer, width, window.viewport.selection);
            if !seen.insert(key)
                || ui
                    .wrap_cache
                    .borrow()
                    .get(&key)
                    .is_some_and(|layout| layout.current(buffer.revision))
            {
                continue;
            }
            let source = if matches!(content.kind, BufferKind::Inbox | BufferKind::Extension)
                && !content.pages.is_empty()
            {
                content.pages[window.viewport.selection.min(content.pages.len() - 1)].clone()
            } else if content.blocks.is_empty() {
                content.lines.clone()
            } else {
                Vec::new()
            };
            jobs.push(Job {
                key,
                revision: buffer.revision,
                source: source.into(),
                blocks: content.blocks.clone(),
                wrapped: ui
                    .wrap_cache
                    .borrow()
                    .get(&key)
                    .cloned()
                    .unwrap_or_default(),
                block_layout: ui
                    .block_layouts
                    .borrow()
                    .get(&(window.buffer, width))
                    .cloned()
                    .unwrap_or_default(),
            });
        }
        jobs
    };
    if !jobs.is_empty() {
        let jobs =
            tokio::task::spawn_blocking(move || jobs.into_iter().map(Job::run).collect::<Vec<_>>())
                .await
                .map_err(|error| {
                    next_agent::Error::Protocol(format!("排版计算任务失败：{error}"))
                })?;
        let ui = state.borrow();
        let mut stale = false;
        for job in jobs {
            if ui
                .desktop
                .buffer(job.key.0)
                .is_none_or(|buffer| buffer.revision != job.revision)
            {
                stale = true;
                continue;
            }
            ui.wrap_cache.borrow_mut().insert(job.key, job.wrapped);
            ui.block_layouts
                .borrow_mut()
                .insert((job.key.0, job.key.1), job.block_layout);
        }
        if stale {
            return Ok(());
        }
    }
    let current = state
        .borrow()
        .desktop
        .arrange(area)
        .into_iter()
        .map(|place| {
            (
                place.window,
                place.area,
                state
                    .borrow()
                    .desktop
                    .window(place.window)
                    .map(|window| (window.buffer, window.viewport.selection)),
            )
        })
        .collect::<Vec<_>>();
    if current != geometry {
        return Ok(());
    }
    finish_prepare(&mut state.borrow_mut(), area);
    Ok(())
}

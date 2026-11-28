//! 只把拥有型正文、旧索引和几何键送计算池；Desktop与RefCell始终留在UI线程
use super::*;
use crate::components::document::NativeBlock;
use crate::scene::text::Line;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};
type Key = (crate::framework::BufferId, u16, usize);
type Geometry = Vec<(WindowId, Rect, Option<(crate::framework::BufferId, usize)>)>;
fn geometry(ui: &Ui, area: Rect) -> Geometry {
    ui.desktop
        .arrange(area)
        .into_iter()
        .map(|place| {
            (
                place.window,
                ui.desktop
                    .window(place.window)
                    .map_or(place.area, |window| window.content_rect(place.area)),
                ui.desktop
                    .window(place.window)
                    .map(|window| (window.buffer, window.viewport.selection)),
            )
        })
        .collect()
}
struct Job {
    key: Key,
    revision: u64,
    source: Arc<Vec<Line<'static>>>,
    blocks: Vec<NativeBlock>,
    wrapped: wrapped::WrappedLines,
    block_layout: blocks::BlockLayout,
}
impl Job {
    fn run(mut self) -> magumu_agent::Result<Self> {
        let started = std::time::Instant::now();
        let lines = if self.blocks.is_empty() {
            self.source
                .iter()
                .cloned()
                .map(Arc::new)
                .collect::<Vec<_>>()
                .into()
        } else {
            self.block_layout
                .update(self.revision, self.key.1, &self.blocks)
        };
        let blocks_us = started.elapsed().as_micros() as u64;
        self.wrapped
            .update_shared(self.revision, self.key.1, &lines)?;
        tracing::debug!(
            target: "magumu_perf",
            buffer = self.key.0.0,
            lines = lines.len(),
            blocks_us,
            wrapped_us = started.elapsed().as_micros() as u64 - blocks_us,
            "document_layout"
        );
        Ok(self)
    }
}
fn plan(ui: &Ui, area: Rect) -> Vec<Job> {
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
        if content.scene.is_some()
            || content.pane.is_some()
            || content.kind == BufferKind::Candidates
        {
            continue;
        }
        let width = window.content_rect(placement.area).width.max(1);
        let key = (window.buffer, width, window.viewport.selection);
        if !seen.insert(key)
            || ui.document_failures.get(&key) == Some(&buffer.revision)
            || ui
                .wrap_cache
                .borrow()
                .get(&key)
                .is_some_and(|layout| layout.current(buffer.revision))
        {
            continue;
        }
        let source = if content.blocks.is_empty() {
            document_lines(content, window.viewport.selection).into_owned()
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
}
/// 首次长历史排版、宽度改变和流式新增行均在计算池更新索引，输入可在等待期间继续处理
pub(crate) async fn prepare(state: &Rc<RefCell<Ui>>, area: Rect) -> magumu_agent::Result<()> {
    let before = geometry(&state.borrow(), area);
    let jobs = plan(&state.borrow(), area);
    if !jobs.is_empty() {
        let jobs =
            tokio::task::spawn_blocking(move || jobs.into_iter().map(run_job).collect::<Vec<_>>())
                .await
                .map_err(|error| {
                    magumu_agent::Error::Protocol(format!("排版计算任务失败：{error}"))
                })?;
        let mut ui = state.borrow_mut();
        // 分割/切Tab/另一个宽度准备已改变几何时，连缓存也不能提交，否则会丢掉旧阅读锚点
        if geometry(&ui, ui.last_area) != before {
            return Ok(());
        }
        let mut stale = false;
        for (key, revision, job) in jobs {
            let job = match job {
                Ok(job) => job,
                Err(error) => {
                    ui.document_failures.insert(key, revision);
                    ui.message = format!("内容排版失败（保留上次画面）：{error}");
                    continue;
                }
            };
            if ui
                .desktop
                .buffer(job.key.0)
                .is_none_or(|buffer| buffer.revision != job.revision)
            {
                stale = true;
                continue;
            }
            restore_readers(&mut ui, &job);
            ui.document_failures.remove(&job.key);
            ui.wrap_cache.borrow_mut().insert(job.key, job.wrapped);
            ui.block_layouts
                .borrow_mut()
                .insert((job.key.0, job.key.1), job.block_layout);
        }
        if stale {
            return Ok(());
        }
    }
    let current = {
        let ui = state.borrow();
        geometry(&ui, ui.last_area)
    };
    if current != before {
        return Ok(());
    }
    finish_prepare(&mut state.borrow_mut(), area);
    Ok(())
}
/// 直接Ui调用的同步入口；正式DesktopSession通过上面的计算池入口准备同一批数据
pub(super) fn prepare_sync(ui: &mut Ui, area: Rect) {
    for job in plan(ui, area) {
        let (key, revision, result) = run_job(job);
        match result {
            Ok(job) => {
                restore_readers(ui, &job);
                ui.document_failures.remove(&job.key);
                ui.wrap_cache.borrow_mut().insert(job.key, job.wrapped);
                ui.block_layouts
                    .borrow_mut()
                    .insert((job.key.0, job.key.1), job.block_layout);
            }
            Err(error) => {
                ui.document_failures.insert(key, revision);
                ui.message = format!("内容排版失败（保留上次画面）：{error}");
            }
        }
    }
}
fn run_job(job: Job) -> (Key, u64, magumu_agent::Result<Job>) {
    (job.key, job.revision, job.run())
}
/// 用提交时的最新滚动位置定位旧块，再映射到新布局；用户在计算期间继续滚动也不会被旧位置覆盖
fn restore_readers(ui: &mut Ui, job: &Job) {
    let windows = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .filter_map(|place| {
            let window = ui.desktop.window(place.window)?;
            (window.buffer == job.key.0
                && window.viewport.selection == job.key.2
                && (!window.viewport.follow
                    || ui
                        .scroll_motions
                        .contains_key(&(window.id, window.buffer, None)))
                && window.content_rect(place.area).width.max(1) == job.key.1)
                .then_some((window.id, window.viewport.scroll))
        })
        .collect::<Vec<_>>();
    for (id, scroll) in windows {
        let Some((buffer, width, page, _)) = ui
            .scroll_bounds
            .get(&id)
            .copied()
            .filter(|(buffer, _, page, _)| *buffer == job.key.0 && *page == job.key.2)
        else {
            continue;
        };
        let restore = |scroll: u16| {
            let wrappers = ui.wrap_cache.borrow();
            let Some(old) = wrappers.get(&(buffer, width, page)) else {
                return scroll as usize;
            };
            let logical = old.logical_line(scroll as usize);
            let row = (scroll as usize).saturating_sub(old.screen_line(logical));
            let layouts = ui.block_layouts.borrow();
            let target = if job.blocks.is_empty() {
                logical
            } else {
                layouts
                    .get(&(buffer, width))
                    .and_then(|layout| layout.anchor(logical))
                    .map_or(logical, |anchor| job.block_layout.resolve(&anchor))
            };
            job.wrapped.screen_line(target)
                + row.min(job.wrapped.row_height(target).saturating_sub(1))
        };
        let restored = restore(scroll);
        if let Some(moving) = ui.scroll_motions.get(&(id, buffer, None)) {
            let target = restore(moving.motion.target as u16);
            ui.scroll_motions
                .get_mut(&(id, buffer, None))
                .unwrap()
                .motion
                .relocate(
                    restored.min(u16::MAX as usize) as u32,
                    target.min(u16::MAX as usize) as u32,
                );
        }
        ui.desktop.viewport_mut(id).unwrap().scroll = restored.min(u16::MAX as usize) as u16;
    }
}

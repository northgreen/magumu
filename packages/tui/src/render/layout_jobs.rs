//! 只把拥有型正文、旧索引和几何键送计算池；Desktop与RefCell始终留在UI线程
use super::*;
use crate::components::document::NativeBlock;
use crate::scene::text::Line;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};
mod budget;
#[cfg(test)]
mod tests;
type Key = (crate::framework::BufferId, u16, usize);
type Geometry =
    Vec<(WindowId, Rect, Option<(crate::framework::BufferId, usize)>)>;
fn geometry(ui: &Ui, area: Rect) -> Geometry {
    ui.desktop
        .arrange(area)
        .into_iter()
        .map(|place| {
            (
                place.window,
                ui.desktop
                    .window(place.window)
                    .map_or(place.area, |window| {
                        window.content_rect(place.area)
                    }),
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
    wrapped: Arc<wrapped::WrappedLines>,
    block_layout: Arc<blocks::BlockLayout>,
    tasks: Option<Vec<content::ContentItem>>,
}
impl Job {
    fn payload_bytes(&self) -> usize {
        budget::payload_bytes(self)
    }
    fn run(mut self) -> magumu_session_api::Result<Self> {
        let started = std::time::Instant::now();
        if let Some(items) = &self.tasks {
            let graph =
                crate::task_graph::layout(items, self.key.2, self.key.1);
            self.source = Arc::new(graph.lines);
            Arc::make_mut(&mut self.wrapped).task_selection =
                Some(graph.selected);
            Arc::make_mut(&mut self.wrapped).task_nodes = Arc::new(graph.nodes);
        } else {
            Arc::make_mut(&mut self.wrapped).task_selection = None;
            Arc::make_mut(&mut self.wrapped).task_nodes = Arc::default();
        }
        let lines = if self.blocks.is_empty() {
            self.source
                .iter()
                .cloned()
                .map(Arc::new)
                .collect::<Vec<_>>()
                .into()
        } else {
            Arc::make_mut(&mut self.block_layout).update(
                self.revision,
                self.key.1,
                &self.blocks,
            )
        };
        let blocks_us = started.elapsed().as_micros() as u64;
        Arc::make_mut(&mut self.wrapped).update_shared(
            self.revision,
            self.key.1,
            &lines,
        )?;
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
        let source = if content.kind == BufferKind::Tasks {
            Vec::new()
        } else if let Some(lines) = ui.group_window_lines(window.id) {
            lines
        } else if content.blocks.is_empty() {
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
            tasks: (content.kind == BufferKind::Tasks)
                .then(|| content.items.clone()),
        });
    }
    jobs
}
/// 同键任务可服务多个窗口；保留至少一个原窗口仍匹配的任务。
fn job_current(ui: &Ui, before: &Geometry, key: Key, revision: u64) -> bool {
    if ui
        .desktop
        .buffer(key.0)
        .is_none_or(|buffer| buffer.revision != revision)
    {
        return false;
    }
    let current = geometry(ui, ui.last_area);
    before.iter().any(|place| {
        place.1.width.max(1) == key.1
            && place.2 == Some((key.0, key.2))
            && current.contains(place)
    })
}
/// 首次长历史排版、宽度改变和流式新增行均在计算池更新索引。
pub(crate) async fn prepare(
    compute: &composition_host::compute::ComputePool,
    state: &Rc<RefCell<Ui>>,
    area: Rect,
) -> magumu_session_api::Result<()> {
    prepare_with_run(compute, state, area, run_job).await
}
async fn prepare_with_run(
    compute: &composition_host::compute::ComputePool,
    state: &Rc<RefCell<Ui>>,
    area: Rect,
    run: impl Fn(Job) -> (Key, u64, magumu_session_api::Result<Job>)
    + Clone
    + Send
    + 'static,
) -> magumu_session_api::Result<()> {
    restore_cached_readers(&mut state.borrow_mut(), area);
    let before = geometry(&state.borrow(), area);
    let jobs = plan(&state.borrow(), area);
    let mut busy = false;
    if !jobs.is_empty() {
        let mut stale = false;
        for job in jobs {
            // 串行队列前项等待期间，后项可能已切换正文或几何。
            // 此处只跳过尚未提交的任务；已进入计算池的任务继续排空。
            if !job_current(&state.borrow(), &before, job.key, job.revision) {
                stale = true;
                continue;
            }
            let attempt = (job.key, job.revision);
            let run = run.clone();
            let result =
                compute.run(job.payload_bytes(), move || run(job)).await;
            let (key, revision, job) = match result {
                Ok(result) => result,
                Err(composition_compat::Error::Busy) => {
                    let mut ui = state.borrow_mut();
                    ui.layout_retry_pending = true;
                    busy = true;
                    if !ui.document_compute_busy {
                        ui.document_compute_busy = true;
                        ui.notify(
                            crate::notifications::Level::Debug,
                            "排版计算暂缓（保留上次画面）：计算池繁忙",
                        );
                    }
                    continue;
                }
                Err(error) => (
                    attempt.0,
                    attempt.1,
                    Err(magumu_session_api::Error::Protocol(format!(
                        "排版计算失败：{error}"
                    ))),
                ),
            };
            let mut ui = state.borrow_mut();
            // 每项完成即提交；下一项等待许可时，已成功窗口可以使用新索引。
            // 错误候选同样复核身份，避免污染新正文的负缓存。
            if !job_current(&ui, &before, key, revision) {
                stale = true;
                continue;
            }
            let job = match job {
                Ok(job) => job,
                Err(error) => {
                    ui.document_failures.insert(key, revision);
                    ui.notify(
                        crate::notifications::Level::Error,
                        format!("内容排版失败（保留上次画面）：{error}"),
                    );
                    continue;
                }
            };
            restore_readers(
                &mut ui,
                job.key,
                &job.wrapped,
                &job.block_layout,
                !job.blocks.is_empty(),
            );
            ui.document_failures.remove(&job.key);
            ui.wrap_cache.borrow_mut().insert(job.key, job.wrapped);
            ui.block_layouts
                .borrow_mut()
                .insert((job.key.0, job.key.1), job.block_layout);
            finish_prepare(&mut ui, area);
        }
        if stale {
            state.borrow_mut().document_compute_busy = busy;
            return Ok(());
        }
    }
    let current = {
        state.borrow_mut().document_compute_busy = busy;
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
    restore_cached_readers(ui, area);
    for job in plan(ui, area) {
        let (key, revision, result) = run_job(job);
        match result {
            Ok(job) => {
                restore_readers(
                    ui,
                    job.key,
                    &job.wrapped,
                    &job.block_layout,
                    !job.blocks.is_empty(),
                );
                ui.document_failures.remove(&job.key);
                ui.wrap_cache.borrow_mut().insert(job.key, job.wrapped);
                ui.block_layouts
                    .borrow_mut()
                    .insert((job.key.0, job.key.1), job.block_layout);
            }
            Err(error) => {
                ui.document_failures.insert(key, revision);
                ui.notify(
                    crate::notifications::Level::Error,
                    format!("内容排版失败（保留上次画面）：{error}"),
                );
            }
        }
    }
}
fn run_job(job: Job) -> (Key, u64, magumu_session_api::Result<Job>) {
    (job.key, job.revision, job.run())
}
/// 已有索引同样需要切换坐标空间；缓存命中仅省排版，不能省阅读锚点恢复。
fn restore_cached_readers(ui: &mut Ui, area: Rect) {
    let mut keys = BTreeSet::new();
    for placement in ui.desktop.arrange(area) {
        let Some(window) = ui.desktop.window(placement.window) else {
            continue;
        };
        let key = (
            window.buffer,
            window.content_rect(placement.area).width.max(1),
            window.viewport.selection,
        );
        if ui.scroll_bounds.get(&window.id).is_some_and(|old| {
            old.0 == key.0 && old.2 == key.2 && old.1 != key.1
        }) {
            keys.insert(key);
        }
    }
    for key in keys {
        let Some(buffer) = ui.desktop.buffer(key.0) else {
            continue;
        };
        let has_blocks = !buffer.content.blocks.is_empty();
        let wrapped = ui.wrap_cache.borrow().get(&key).cloned();
        let Some(wrapped) = wrapped.filter(|w| w.current(buffer.revision))
        else {
            continue;
        };
        let layout = ui.block_layouts.borrow().get(&(key.0, key.1)).cloned();
        let Some(layout) = layout else {
            continue;
        };
        restore_readers(ui, key, &wrapped, &layout, has_blocks);
    }
}

/// 以最新位置定位旧块再映射；计算期间的新滚动不会被旧任务覆盖。
fn restore_readers(
    ui: &mut Ui,
    key: Key,
    wrapped: &wrapped::WrappedLines,
    block_layout: &blocks::BlockLayout,
    has_blocks: bool,
) {
    let windows = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .filter_map(|place| {
            let window = ui.desktop.window(place.window)?;
            (window.buffer == key.0
                && window.viewport.selection == key.2
                && (!window.viewport.follow
                    || ui.scroll_motions.contains_key(&(
                        window.id,
                        window.buffer,
                        None,
                    )))
                && window.content_rect(place.area).width.max(1) == key.1)
                .then_some((
                    window.id,
                    window.viewport.scroll,
                    usize::from(window.content_rect(place.area).height),
                ))
        })
        .collect::<Vec<_>>();
    for (id, scroll, height) in windows {
        let Some((buffer, width, page, _)) =
            ui.scroll_bounds.get(&id).copied().filter(
                |(buffer, _, page, _)| *buffer == key.0 && *page == key.2,
            )
        else {
            continue;
        };
        let anchor = ui
            .desktop
            .window(id)
            .unwrap()
            .reading_anchor
            .clone()
            .filter(|anchor| {
                anchor.page == page && anchor.mapped_scroll == scroll
            });
        let restore = |scroll: u16, preserve: bool| {
            let wrappers = ui.wrap_cache.borrow();
            let Some(old) = wrappers.get(&(buffer, width, page)) else {
                return (scroll as usize, 0, scroll as usize);
            };
            if let Some(mapped) = wrapped::map_history_scroll(
                old,
                wrapped,
                scroll as usize,
                height,
            ) {
                let line = wrapped.logical_line(mapped);
                return (
                    line,
                    mapped.saturating_sub(wrapped.screen_line(line)),
                    mapped,
                );
            }
            let (logical, row) = anchor
                .as_ref()
                .filter(|_| preserve)
                .map(|anchor| (anchor.line, anchor.row))
                .unwrap_or_else(|| {
                    let line = old.logical_line(scroll as usize);
                    (
                        line,
                        (scroll as usize).saturating_sub(old.screen_line(line)),
                    )
                });
            let layouts = ui.block_layouts.borrow();
            let target = if !has_blocks {
                logical
            } else {
                layouts
                    .get(&(buffer, width))
                    .and_then(|layout| layout.anchor(logical))
                    .map_or(logical, |anchor| block_layout.resolve(&anchor))
            };
            let mapped = wrapped.screen_line(target)
                + row.min(wrapped.row_height(target).saturating_sub(1));
            (target, row, mapped)
        };
        let (line, row, restored) = restore(scroll, true);
        if let Some(moving) = ui.scroll_motions.get(&(id, buffer, None)) {
            let (_, _, target) = restore(moving.motion.target as u16, false);
            ui.scroll_motions
                .get_mut(&(id, buffer, None))
                .unwrap()
                .motion
                .relocate(
                    restored.min(u16::MAX as usize) as u32,
                    target.min(u16::MAX as usize) as u32,
                );
        }
        ui.desktop.viewport_mut(id).unwrap().scroll =
            restored.min(u16::MAX as usize) as u16;
        ui.desktop.set_reading_anchor(
            id,
            crate::framework::ReadingAnchor {
                line,
                row,
                page,
                mapped_scroll: restored.min(u16::MAX as usize) as u16,
            },
        );
    }
}

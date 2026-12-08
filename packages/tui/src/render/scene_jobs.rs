//! 显示树几何与着色在计算池准备；前台保留上一份可读画面，提交检查内容/主题/视口
use crate::{
    Ui,
    framework::{BufferId, WindowId},
    scene::{
        Tree,
        highlight::ResolvedTheme,
        layout::{Engine, Layout, Offset},
        paint,
    },
};
use magumu_session_api::Result;
use ratatui::{buffer::Buffer, layout::Rect};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};
mod budget;
#[cfg(test)]
mod tests;
#[derive(Clone)]
struct SceneIdentity(Arc<()>);
impl PartialEq for SceneIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for SceneIdentity {}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    buffer: BufferId,
    scene: SceneIdentity,
    revision: u64,
    area: Rect,
    offsets: Vec<(u64, Offset)>,
    theme: u64,
    focused: bool,
}
#[derive(Clone)]
pub(crate) struct Cached {
    key: Key,
    engine: Arc<Engine>,
    layout: Arc<Layout>,
    pub cells: Arc<Buffer>,
}
struct Job {
    window: WindowId,
    key: Key,
    tree: Arc<Tree>,
    theme: Arc<ResolvedTheme>,
    previous: Option<Cached>,
}
impl Job {
    // 共享来源按本次持有的载荷计费；读取长度，不复制正文或单元格。
    fn payload_bytes(&self) -> usize {
        budget::payload_bytes(self)
    }
    // 主题/焦点不进入几何复用条件；只有真正重排才Arc::make_mut复制Engine。
    // 工作线程只持拥有型Tree/Theme/缓存，不访问Ui，也不借用LocalSet状态。
    fn run(self) -> Result<(WindowId, Cached)> {
        let mut engine = self
            .previous
            .as_ref()
            .map(|cache| cache.engine.clone())
            .unwrap_or_default();
        let reuse = self.previous.as_ref().filter(|cache| {
            cache.key.buffer == self.key.buffer
                && cache.key.scene == self.key.scene
                && cache.key.revision == self.key.revision
                && cache.key.area == self.key.area
                && cache.key.offsets == self.key.offsets
        });
        let layout = if let Some(cache) = reuse {
            cache.layout.clone()
        } else {
            let offsets = self.key.offsets.iter().copied().collect();
            Arc::new(Arc::make_mut(&mut engine).layout(
                &self.tree,
                self.key.area,
                &offsets,
            )?)
        };
        let mut cells = Buffer::empty(self.key.area);
        paint::paint(&self.tree, &layout, &self.theme, &mut cells)?;
        if let Some(previous) = &self.previous {
            paint::preserve_wide_transitions(&previous.cells, &mut cells);
        }
        Ok((
            self.window,
            Cached {
                key: self.key,
                engine,
                layout,
                cells: Arc::new(cells),
            },
        ))
    }
}
fn key(ui: &Ui, window: WindowId, area: Rect) -> Option<Key> {
    let window = ui.desktop.window(window)?;
    let buffer = ui.desktop.buffer(window.buffer)?;
    let scene = buffer.content.scene.as_ref()?;
    let offsets = ui
        .scene_views
        .get(&(window.id, window.buffer))
        .filter(|view| {
            view.scene
                .as_ref()
                .is_some_and(|id| Arc::ptr_eq(id, &scene.tree.identity))
        })
        .map(|view| {
            view.offsets
                .iter()
                .map(|(id, offset)| (*id, *offset))
                .collect()
        })
        .unwrap_or_default();
    Some(Key {
        buffer: window.buffer,
        scene: SceneIdentity(scene.tree.identity.clone()),
        revision: scene.tree.revision(),
        area,
        offsets,
        theme: ui.appearance.as_ref()?.theme().revision,
        focused: ui.desktop.focused() == Some(window.id),
    })
}
/// 为可见窗口收集拥有型任务；结果在当前完整key匹配后才更新画面或负缓存
pub(crate) async fn prepare(
    compute: &composition_host::compute::ComputePool,
    state: &Rc<RefCell<Ui>>,
    area: Rect,
) -> Result<()> {
    {
        let mut ui = state.borrow_mut();
        let windows = ui
            .desktop
            .windows()
            .map(|window| window.id)
            .collect::<std::collections::BTreeSet<_>>();
        let buffers = ui
            .desktop
            .buffers()
            .filter(|buffer| buffer.content.scene.is_some())
            .map(|buffer| buffer.id)
            .collect::<std::collections::BTreeSet<_>>();
        ui.scene_views.retain(|(window, buffer), _| {
            windows.contains(window) && buffers.contains(buffer)
        });
        let visible = ui
            .desktop
            .arrange(area)
            .into_iter()
            .filter_map(|placement| {
                let window = ui.desktop.window(placement.window)?;
                ui.desktop.buffer(window.buffer)?.content.scene.as_ref()?;
                Some(placement.window)
            })
            .collect::<std::collections::BTreeSet<_>>();
        ui.scene_frames.retain(|window, _| visible.contains(window));
        ui.scene_failures
            .retain(|window, _| visible.contains(window));
    }
    let jobs = {
        let ui = state.borrow();
        ui.desktop
            .arrange(area)
            .into_iter()
            .filter_map(|placement| {
                let window = ui.desktop.window(placement.window)?;
                let content = &ui.desktop.buffer(window.buffer)?.content;
                let tree = content.scene.as_ref()?.tree.clone();
                let rect = window.content_rect(placement.area);
                let key = key(&ui, window.id, rect)?;
                if ui.scene_failures.get(&window.id).is_some_and(|failed| {
                    failed.buffer == key.buffer
                        && failed.scene == key.scene
                        && failed.revision == key.revision
                        && failed.area == key.area
                }) || ui
                    .scene_frames
                    .get(&window.id)
                    .is_some_and(|cache| cache.key == key)
                {
                    return None;
                }
                Some(Job {
                    window: window.id,
                    key,
                    tree,
                    theme: Arc::new(
                        ui.appearance.as_ref()?.theme().with_focus(
                            ui.desktop.focused() == Some(window.id),
                        ),
                    ),
                    previous: ui.scene_frames.get(&window.id).cloned(),
                })
            })
            .collect::<Vec<_>>()
    };
    if jobs.is_empty() {
        state.borrow_mut().scene_compute_busy = false;
        return Ok(());
    }
    let mut busy = false;
    for job in jobs {
        let attempt = (job.window, job.key.clone());
        let result = compute
            .run(job.payload_bytes(), move || {
                let window = job.window;
                let key = job.key.clone();
                (window, key, job.run())
            })
            .await;
        let (window, attempt, result) = match result {
            Ok(result) => result,
            Err(composition_compat::Error::Busy) => {
                let mut ui = state.borrow_mut();
                ui.layout_retry_pending = true;
                busy = true;
                if !ui.scene_compute_busy {
                    ui.scene_compute_busy = true;
                    ui.notify(
                        crate::notifications::Level::Debug,
                        "显示树排版暂缓（保留上次画面）：计算池繁忙",
                    );
                }
                continue;
            }
            Err(error) => (
                attempt.0,
                attempt.1,
                Err(magumu_session_api::Error::Protocol(format!(
                    "显示树排版计算失败：{error}"
                ))),
            ),
        };
        let mut ui = state.borrow_mut();
        let geometry = ui
            .desktop
            .arrange(ui.last_area)
            .into_iter()
            .map(|p| (p.window, p.area))
            .collect::<BTreeMap<_, _>>();
        let Some(view) = ui.desktop.window(window) else {
            continue;
        };
        let Some(area) = geometry.get(&window) else {
            continue;
        };
        if key(&ui, window, view.content_rect(*area)).as_ref() != Some(&attempt)
        {
            continue;
        }
        let mut cached = match result {
            Ok((_, cached)) => cached,
            Err(error) => {
                ui.scene_failures.insert(window, attempt);
                ui.notify(
                    crate::notifications::Level::Error,
                    format!("显示树排版失败（保留上次画面）：{error}"),
                );
                continue;
            }
        };
        if let Some(view) = ui.scene_views.get_mut(&(window, cached.key.buffer))
        {
            view.offsets.retain(|id, offset| {
                let Some(bounds) = cached.layout.scroll_bounds.get(id) else {
                    return false;
                };
                offset.x = offset.x.min(bounds.width);
                offset.y = offset.y.min(bounds.height);
                offset.x > 0 || offset.y > 0
            });
            cached.key.offsets = view
                .offsets
                .iter()
                .map(|(id, offset)| (*id, *offset))
                .collect();
        }
        ui.scene_frames.insert(window, cached);
        ui.scene_failures.remove(&window);
    }
    state.borrow_mut().scene_compute_busy = busy;
    Ok(())
}
/// 输入使用屏幕上已显示的几何；新内容或分割尚未准备时，不把旧节点ID重定向到新树
pub(crate) fn current_layout(ui: &Ui, window: WindowId) -> Option<Arc<Layout>> {
    let view = ui.desktop.window(window)?;
    let cached = ui.scene_frames.get(&window)?;
    let placement = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|p| p.window == window)?;
    let current = key(ui, window, view.content_rect(placement.area))?;
    if current.buffer != cached.key.buffer
        || current.scene != cached.key.scene
        || current.revision != cached.key.revision
        || current.area != cached.key.area
    {
        return None;
    }
    Some(cached.layout.clone())
}
pub(crate) fn draw(
    frame: &mut ratatui::Frame,
    ui: &Ui,
    window: WindowId,
    area: Rect,
) {
    if let Some(cached) = ui.scene_frames.get(&window)
        && cached.cells.area == area
    {
        paint::copy_cells(&cached.cells, frame.buffer_mut(), area);
    }
}

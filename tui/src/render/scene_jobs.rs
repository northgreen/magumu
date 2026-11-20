//! 显示树几何与着色在计算池准备；前台保留上一份可读画面，提交检查内容/主题/视口
use crate::{
    Ui,
    framework::{BufferId, WindowId},
    scene::{
        Content, Tree,
        highlight::ResolvedTheme,
        layout::{Engine, Layout, Offset},
        paint,
    },
};
use next_agent::{Error, Result};
use ratatui::{
    buffer::Buffer,
    layout::{Margin, Rect},
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    buffer: BufferId,
    revision: u64,
    area: Rect,
    scroll: u16,
    horizontal: u16,
    theme: u64,
}
#[derive(Clone)]
pub(crate) struct Cached {
    key: Key,
    engine: Engine,
    layout: Arc<Layout>,
    pub cells: Buffer,
}
struct Job {
    window: WindowId,
    key: Key,
    tree: Arc<Tree>,
    theme: Arc<ResolvedTheme>,
    previous: Option<Cached>,
}
impl Job {
    fn run(self) -> Result<(WindowId, Cached)> {
        let mut engine = self
            .previous
            .as_ref()
            .map(|cache| cache.engine.clone())
            .unwrap_or_default();
        let reuse = self.previous.as_ref().filter(|cache| {
            cache.key.buffer == self.key.buffer
                && cache.key.revision == self.key.revision
                && cache.key.area == self.key.area
                && cache.key.scroll == self.key.scroll
                && cache.key.horizontal == self.key.horizontal
        });
        let layout = if let Some(cache) = reuse {
            cache.layout.clone()
        } else {
            let scroll = first_scroll(&self.tree);
            let offsets = scroll
                .map(|id| {
                    BTreeMap::from([(
                        id,
                        Offset {
                            x: u32::from(self.key.horizontal),
                            y: u32::from(self.key.scroll),
                        },
                    )])
                })
                .unwrap_or_default();
            Arc::new(engine.layout(&self.tree, self.key.area, &offsets)?)
        };
        let mut cells = Buffer::empty(self.key.area);
        paint::paint(&self.tree, &layout, &self.theme, &mut cells)?;
        Ok((
            self.window,
            Cached {
                key: self.key,
                engine,
                layout,
                cells,
            },
        ))
    }
}
fn first_scroll(tree: &Tree) -> Option<u64> {
    // TODO: 将键盘/鼠标路由到各Window中命中的Scroll节点；目前外层窗口控制首个滚动区
    let mut stack = tree.root().into_iter().collect::<Vec<_>>();
    while let Some(id) = stack.pop() {
        let node = tree.node(id)?;
        if matches!(node.content, Content::Scroll { .. }) {
            return Some(id);
        }
        stack.extend(node.content.children().iter().rev().copied());
    }
    None
}
fn key(ui: &Ui, window: WindowId, area: Rect) -> Option<Key> {
    let window = ui.desktop.window(window)?;
    let buffer = ui.desktop.buffer(window.buffer)?;
    buffer.content.scene.as_ref()?;
    Some(Key {
        buffer: window.buffer,
        revision: buffer.revision,
        area,
        scroll: window.viewport.scroll,
        horizontal: window.viewport.horizontal,
        theme: ui.appearance.as_ref()?.theme().revision,
    })
}
fn inner(area: Rect, border: bool) -> Rect {
    if border {
        area.inner(Margin {
            horizontal: 1,
            vertical: 1,
        })
    } else {
        area
    }
}
pub(crate) async fn prepare(state: &Rc<RefCell<Ui>>, area: Rect) -> Result<()> {
    {
        let mut ui = state.borrow_mut();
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
                let rect = inner(placement.area, window.border);
                let key = key(&ui, window.id, rect)?;
                if ui.scene_failures.get(&window.id).is_some_and(|failed| {
                    failed.buffer == key.buffer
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
                    theme: ui.appearance.as_ref()?.theme(),
                    previous: ui.scene_frames.get(&window.id).cloned(),
                })
            })
            .collect::<Vec<_>>()
    };
    if jobs.is_empty() {
        return Ok(());
    }
    let results = tokio::task::spawn_blocking(move || {
        jobs.into_iter()
            .map(|job| {
                let window = job.window;
                let key = job.key.clone();
                (window, key, job.run())
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|error| Error::Protocol(format!("显示树排版任务失败：{error}")))?;
    let mut ui = state.borrow_mut();
    let geometry = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .map(|p| (p.window, p.area))
        .collect::<BTreeMap<_, _>>();
    for (window, attempt, result) in results {
        let Some(view) = ui.desktop.window(window) else {
            continue;
        };
        let Some(area) = geometry.get(&window) else {
            continue;
        };
        if key(&ui, window, inner(*area, view.border)).as_ref() != Some(&attempt) {
            continue;
        }
        let cached = match result {
            Ok((_, cached)) => cached,
            Err(error) => {
                ui.scene_failures.insert(window, attempt);
                ui.message = format!("显示树排版失败（保留上次画面）：{error}");
                continue;
            }
        };
        if let Some(scroll) = first_scroll(
            &ui.desktop
                .buffer(view.buffer)
                .unwrap()
                .content
                .scene
                .as_ref()
                .unwrap()
                .tree,
        ) {
            let maximum = cached
                .layout
                .scroll_bounds
                .get(&scroll)
                .map_or(0, |extent| extent.height.min(u32::from(u16::MAX)) as u16);
            ui.scroll_bounds.insert(
                window,
                (cached.key.buffer, cached.key.area.width, 0, maximum),
            );
        }
        ui.scene_frames.insert(window, cached);
        ui.scene_failures.remove(&window);
    }
    Ok(())
}
pub(crate) fn draw(frame: &mut ratatui::Frame, ui: &Ui, window: WindowId, area: Rect) {
    if let Some(cached) = ui.scene_frames.get(&window)
        && cached.cells.area == area
    {
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                frame.buffer_mut()[(x, y)] = cached.cells[(x, y)].clone();
            }
        }
    }
}

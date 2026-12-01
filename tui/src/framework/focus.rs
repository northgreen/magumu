//! 页内焦点、模态遮挡和只读几何命中；鼠标可命中不接受键盘焦点的浮层
use super::*;
use ratatui::layout::Rect;
use std::collections::BTreeMap;

impl<B> Desktop<B> {
    pub(super) fn ordered_floats(&self, tab: TabId) -> Vec<WindowId> {
        let mut ids = self.tabs[&tab].floats.clone();
        ids.sort_by_key(|id| match &self.windows[id].mode {
            WindowMode::Floating(p) => p.layer,
            _ => 0,
        });
        ids
    }
    /// 活动页最高模态浮窗；没有模态或活动页时返回None
    pub fn modal(&self) -> Option<WindowId> {
        self.active.and_then(|tab| self.modal_in(tab))
    }
    fn modal_in(&self, tab: TabId) -> Option<WindowId> {
        self.ordered_floats(tab)
            .into_iter()
            .rev()
            .find(|id| matches!(&self.windows[id].mode,WindowMode::Floating(p) if p.modal))
    }
    pub(super) fn eligible(&self, id: WindowId) -> bool {
        self.active.is_some_and(|tab| self.eligible_in(tab, id))
    }
    fn eligible_in(&self, tab: TabId, id: WindowId) -> bool {
        self.windows.get(&id).is_some_and(|w| w.focusable)
            && self.pointer_eligible_in(tab, id)
    }
    fn pointer_eligible_in(&self, tab: TabId, id: WindowId) -> bool {
        let Some(w) = self.windows.get(&id) else {
            return false;
        };
        if w.tab != tab {
            return false;
        }
        let Some(modal) = self.modal_in(tab) else {
            return true;
        };
        let floats = self.ordered_floats(tab);
        let boundary = floats.iter().position(|id| *id == modal).unwrap();
        floats
            .iter()
            .position(|i| *i == id)
            .is_some_and(|i| i >= boundary)
    }
    /// 聚焦并提升同层浮窗；拒绝未知、不可聚焦、非活动页或模态下方窗口
    pub fn focus(&mut self, id: WindowId) -> FrameworkResult<()> {
        let window =
            self.windows.get(&id).ok_or(FrameworkError::UnknownWindow)?;
        if !window.focusable {
            return Err(FrameworkError::NotFocusable);
        }
        if Some(window.tab) != self.active {
            return Err(FrameworkError::InactiveTab);
        }
        if !self.eligible(id) {
            return Err(FrameworkError::ModalBlocked);
        }
        let tab = self.windows[&id].tab;
        let previous = self.tabs[&tab].focus;
        if previous != Some(id)
            && matches!(self.windows[&id].mode, WindowMode::Floating(_))
        {
            self.windows.get_mut(&id).unwrap().return_focus = previous;
        }
        self.tabs.get_mut(&tab).unwrap().focus = Some(id);
        if matches!(self.windows[&id].mode, WindowMode::Floating(_)) {
            let floats = &mut self.tabs.get_mut(&tab).unwrap().floats;
            floats.retain(|i| *i != id);
            floats.push(id);
        }
        Ok(())
    }
    /// 在当前合法焦点范围环绕移动；无活动页或合法目标时保持不变
    pub fn cycle_focus(&mut self, delta: isize) -> FrameworkResult<()> {
        let Some(tab) = self.active else {
            return Ok(());
        };
        let mut ids = self.tabs[&tab]
            .layout
            .as_ref()
            .map(Tile::windows)
            .unwrap_or_default();
        ids.extend(self.ordered_floats(tab));
        ids.retain(|id| self.eligible(*id));
        if ids.is_empty() {
            return Ok(());
        }
        let index = ids
            .iter()
            .position(|id| Some(*id) == self.focused())
            .unwrap_or(0);
        self.focus(
            ids[(index as isize + delta).rem_euclid(ids.len() as isize)
                as usize],
        )
    }
    /// 连带关闭锚定子浮窗并恢复该页合法焦点；保留Buffer，未知窗口返回UnknownWindow
    pub fn close_window(&mut self, id: WindowId) -> FrameworkResult<()> {
        let w = self
            .windows
            .get(&id)
            .ok_or(FrameworkError::UnknownWindow)?
            .clone();
        let children = self
            .windows
            .values()
            .filter(|window| {
                matches!(&window.mode, WindowMode::Floating(placement)
                    if placement.anchor == Anchor::Window(id))
            })
            .map(|window| window.id)
            .collect::<Vec<_>>();
        for child in children {
            self.close_window(child)?;
        }
        self.windows.remove(&id);
        self.closed_buffer_views.insert(w.buffer);
        self.closed_buffer_views
            .extend(w.buffer_tabs.iter().flatten().copied());
        let t = self.tabs.get_mut(&w.tab).unwrap();
        t.layout = t.layout.take().and_then(|node| node.remove(id));
        t.floats.retain(|f| *f != id);
        if t.focus == Some(id) {
            t.focus = None;
            let fallback = w
                .return_focus
                .filter(|id| self.eligible_in(w.tab, *id))
                .or_else(|| {
                    self.ordered_floats(w.tab)
                        .into_iter()
                        .rev()
                        .find(|id| self.eligible_in(w.tab, *id))
                })
                .or_else(|| {
                    self.tabs[&w.tab].layout.as_ref().and_then(|node| {
                        node.windows()
                            .into_iter()
                            .find(|id| self.eligible_in(w.tab, *id))
                    })
                });
            self.tabs.get_mut(&w.tab).unwrap().focus = fallback;
        }
        Ok(())
    }
    fn float_rect(
        &self,
        id: WindowId,
        bounds: Rect,
        rects: &BTreeMap<WindowId, Rect>,
    ) -> Rect {
        let w = &self.windows[&id];
        let WindowMode::Floating(p) = &w.mode else {
            return rects.get(&id).copied().unwrap_or_default();
        };
        let anchor = match p.anchor {
            Anchor::Tab => bounds,
            Anchor::Window(id) => rects
                .get(&id)
                .copied()
                .unwrap_or_else(|| self.float_rect(id, bounds, rects)),
        };
        p.rect(anchor, bounds, w.min_width, w.min_height)
    }
    /// 在终端区域内只读布局；输出从平铺到最高浮窗，空间不足允许零尺寸
    pub fn arrange(&self, area: Rect) -> Vec<Placement> {
        let Some(tab) = self.active else {
            return vec![];
        };
        let mut tiles = vec![];
        if let Some(layout) = &self.tabs[&tab].layout {
            layout.arrange(
                area,
                &|id| {
                    let w = &self.windows[&id];
                    (w.min_width, w.min_height)
                },
                &|id| self.windows[&id].options.separator,
                &mut tiles,
                &mut vec![],
            );
        }
        let mut rects = tiles.iter().copied().collect::<BTreeMap<_, _>>();
        let mut out = tiles
            .into_iter()
            .map(|(window, area)| Placement {
                window,
                area,
                floating: false,
            })
            .collect::<Vec<_>>();
        for id in self.ordered_floats(tab) {
            let rect = self.float_rect(id, area, &rects);
            rects.insert(id, rect);
            out.push(Placement {
                window: id,
                area: rect,
                floating: true,
            });
        }
        out
    }
    /// 返回布局实际占用的共享分割线；与arrange使用同一分割计算。
    pub fn separators(&self, area: Rect) -> Vec<Rect> {
        let mut lines = vec![];
        if let Some(layout) =
            self.active.and_then(|id| self.tabs[&id].layout.as_ref())
        {
            layout.arrange(
                area,
                &|id| {
                    let w = &self.windows[&id];
                    (w.min_width, w.min_height)
                },
                &|id| self.windows[&id].options.separator,
                &mut vec![],
                &mut lines,
            );
        }
        lines
    }
    /// 按终端列x/行y从顶层命中；遵守模态遮挡，不过滤不可聚焦的鼠标浮层
    pub fn hit_test(&self, area: Rect, x: u16, y: u16) -> Option<WindowId> {
        self.arrange(area)
            .into_iter()
            .rev()
            .find(|p| {
                p.area.contains((x, y).into())
                    && self.active.is_some_and(|tab| {
                        self.pointer_eligible_in(tab, p.window)
                    })
            })
            .map(|p| p.window)
    }
}

use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub struct Desktop<B> {
    next: u64,
    buffers: BTreeMap<BufferId, Buffer<B>>,
    pub(super) windows: BTreeMap<WindowId, Window>,
    pub(super) tabs: BTreeMap<TabId, Tab>,
    pub(super) active: Option<TabId>,
    invalidated: BTreeSet<WindowId>,
}
impl<B> Default for Desktop<B> {
    fn default() -> Self {
        Self {
            next: 0,
            buffers: BTreeMap::new(),
            windows: BTreeMap::new(),
            tabs: BTreeMap::new(),
            active: None,
            invalidated: BTreeSet::new(),
        }
    }
}
impl<B> Desktop<B> {
    pub(crate) fn identity_cursor(&self) -> u64 {
        self.next
    }
    /// 已校验的候选导入几何和选定内容，不覆盖未授予候选的业务Buffer。
    pub(crate) fn adopt_candidate(&mut self, candidate: &mut Self, buffers: &[BufferId]) {
        for id in buffers {
            if let Some(buffer) = candidate.buffers.remove(id) {
                self.buffers.insert(*id, buffer);
            }
        }
        self.next = self.next.max(candidate.next);
        self.windows = std::mem::take(&mut candidate.windows);
        self.tabs = std::mem::take(&mut candidate.tabs);
        self.active = candidate.active;
        self.invalidated.extend(self.windows.keys().copied());
    }
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    pub fn create_buffer(&mut self, title: impl Into<String>, content: B) -> BufferId {
        let id = BufferId(self.id());
        self.buffers.insert(
            id,
            Buffer {
                id,
                title: title.into(),
                revision: 0,
                content,
            },
        );
        id
    }
    pub fn buffer(&self, id: BufferId) -> Option<&Buffer<B>> {
        self.buffers.get(&id)
    }
    pub fn buffer_mut(&mut self, id: BufferId) -> Option<&mut Buffer<B>> {
        self.buffers.get_mut(&id)
    }
    pub fn update_buffer(
        &mut self,
        id: BufferId,
        update: impl FnOnce(&mut B),
    ) -> FrameworkResult<()> {
        let buffer = self
            .buffers
            .get_mut(&id)
            .ok_or(FrameworkError::UnknownBuffer)?;
        update(&mut buffer.content);
        buffer.revision += 1;
        self.invalidated.extend(
            self.windows
                .values()
                .filter(|w| w.buffer == id)
                .map(|w| w.id),
        );
        Ok(())
    }
    pub fn take_invalidated(&mut self) -> Vec<WindowId> {
        std::mem::take(&mut self.invalidated)
            .into_iter()
            .filter(|id| self.windows.contains_key(id))
            .collect()
    }
    pub fn buffers(&self) -> impl Iterator<Item = &Buffer<B>> {
        self.buffers.values()
    }
    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }
    pub fn viewport_mut(&mut self, id: WindowId) -> FrameworkResult<&mut Viewport> {
        Ok(&mut self
            .windows
            .get_mut(&id)
            .ok_or(FrameworkError::UnknownWindow)?
            .viewport)
    }
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.get(&id)
    }
    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.values()
    }
    pub fn active_tab(&self) -> Option<TabId> {
        self.active
    }
    pub fn focused(&self) -> Option<WindowId> {
        self.active
            .and_then(|id| self.tabs[&id].focus)
            .filter(|id| self.eligible(*id))
            .or_else(|| self.modal())
    }
    pub fn remove_buffer(&mut self, id: BufferId) -> FrameworkResult<B> {
        if self.windows.values().any(|w| w.buffer == id) {
            return Err(FrameworkError::BufferInUse);
        }
        self.buffers
            .remove(&id)
            .map(|b| b.content)
            .ok_or(FrameworkError::UnknownBuffer)
    }
    pub fn create_tab(&mut self, name: impl Into<String>) -> TabId {
        let id = TabId(self.id());
        self.tabs.insert(
            id,
            Tab {
                id,
                name: name.into(),
                layout: None,
                focus: None,
                floats: vec![],
            },
        );
        if self.active.is_none() {
            self.active = Some(id);
        }
        id
    }
    pub fn select_tab(&mut self, id: TabId) -> FrameworkResult<()> {
        if !self.tabs.contains_key(&id) {
            return Err(FrameworkError::UnknownTab);
        }
        if self.active != Some(id) && self.modal().is_some() {
            return Err(FrameworkError::ModalBlocked);
        }
        self.active = Some(id);
        Ok(())
    }
    pub fn cycle_tab(&mut self, delta: isize) -> FrameworkResult<()> {
        let ids = self.tabs.keys().copied().collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(());
        }
        let index = ids
            .iter()
            .position(|id| Some(*id) == self.active)
            .unwrap_or(0);
        self.select_tab(ids[(index as isize + delta).rem_euclid(ids.len() as isize) as usize])
    }
    pub fn close_tab(&mut self, id: TabId) -> FrameworkResult<()> {
        if !self.tabs.contains_key(&id) {
            return Err(FrameworkError::UnknownTab);
        }
        let ids = self
            .windows
            .values()
            .filter(|w| w.tab == id)
            .map(|w| w.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.windows.remove(&id);
        }
        self.tabs.remove(&id);
        if self.active == Some(id) {
            self.active = self.tabs.keys().next().copied();
        }
        Ok(())
    }
    fn new_window(
        &mut self,
        tab: TabId,
        buffer: BufferId,
        mode: WindowMode,
        focusable: bool,
    ) -> FrameworkResult<WindowId> {
        if !self.tabs.contains_key(&tab) {
            return Err(FrameworkError::UnknownTab);
        }
        if !self.buffers.contains_key(&buffer) {
            return Err(FrameworkError::UnknownBuffer);
        }
        let id = WindowId(self.id());
        let previous = self.tabs[&tab].focus;
        self.windows.insert(
            id,
            Window {
                id,
                tab,
                buffer,
                mode,
                viewport: Viewport::default(),
                focusable,
                title: None,
                border: true,
                min_width: 1,
                min_height: 1,
                return_focus: previous,
                dock_layout: None,
            },
        );
        Ok(id)
    }
    pub fn add_tiled(
        &mut self,
        tab: TabId,
        buffer: BufferId,
        focusable: bool,
    ) -> FrameworkResult<WindowId> {
        let id = self.new_window(tab, buffer, WindowMode::Tiled, focusable)?;
        let t = self.tabs.get_mut(&tab).unwrap();
        t.layout = Some(match t.layout.take() {
            None => Tile::Window(id),
            Some(old) => Tile::split(
                Axis::Horizontal,
                SplitSize::Percent(50),
                old,
                Tile::Window(id),
            ),
        });
        if focusable && t.focus.is_none() {
            t.focus = Some(id);
        }
        Ok(id)
    }
    pub fn set_layout(&mut self, tab: TabId, layout: Tile) -> FrameworkResult<()> {
        let t = self.tabs.get(&tab).ok_or(FrameworkError::UnknownTab)?;
        let expected = self
            .windows
            .values()
            .filter(|w| w.tab == tab && matches!(w.mode, WindowMode::Tiled))
            .map(|w| w.id)
            .collect::<BTreeSet<_>>();
        let ids = layout.windows();
        let unique = ids.iter().copied().collect::<BTreeSet<_>>();
        if unique.len() != ids.len() || unique != expected {
            return Err(FrameworkError::InvalidLayout);
        }
        let _ = t;
        self.tabs.get_mut(&tab).unwrap().layout = Some(layout);
        Ok(())
    }
    pub fn bind(&mut self, window: WindowId, buffer: BufferId) -> FrameworkResult<()> {
        if !self.buffers.contains_key(&buffer) {
            return Err(FrameworkError::UnknownBuffer);
        }
        let w = self
            .windows
            .get_mut(&window)
            .ok_or(FrameworkError::UnknownWindow)?;
        w.buffer = buffer;
        w.viewport = Viewport::default();
        Ok(())
    }
    pub fn set_minimum(&mut self, id: WindowId, width: u16, height: u16) -> FrameworkResult<()> {
        let w = self
            .windows
            .get_mut(&id)
            .ok_or(FrameworkError::UnknownWindow)?;
        w.min_width = width;
        w.min_height = height;
        Ok(())
    }
    pub fn decorate_window(
        &mut self,
        id: WindowId,
        title: Option<String>,
        border: bool,
    ) -> FrameworkResult<()> {
        let window = self
            .windows
            .get_mut(&id)
            .ok_or(FrameworkError::UnknownWindow)?;
        window.title = title;
        window.border = border;
        Ok(())
    }
    pub fn split(
        &mut self,
        id: WindowId,
        axis: Axis,
        size: SplitSize,
    ) -> FrameworkResult<WindowId> {
        let w = self
            .windows
            .get(&id)
            .ok_or(FrameworkError::UnknownWindow)?
            .clone();
        if !matches!(w.mode, WindowMode::Tiled) {
            return Err(FrameworkError::NotTiled);
        }
        let new = self.new_window(w.tab, w.buffer, WindowMode::Tiled, w.focusable)?;
        self.windows.get_mut(&new).unwrap().viewport = w.viewport;
        let copy = self.windows.get_mut(&new).unwrap();
        copy.title = w.title;
        copy.border = w.border;
        copy.min_width = w.min_width;
        copy.min_height = w.min_height;
        let replacement = Tile::split(axis, size, Tile::Window(id), Tile::Window(new));
        self.tabs
            .get_mut(&w.tab)
            .unwrap()
            .layout
            .as_mut()
            .unwrap()
            .replace(id, &replacement);
        Ok(new)
    }
    fn validate_anchor(
        &self,
        tab: TabId,
        id: Option<WindowId>,
        anchor: Anchor,
    ) -> FrameworkResult<()> {
        let mut current = anchor;
        let mut seen = BTreeSet::new();
        while let Anchor::Window(target) = current {
            if Some(target) == id || !seen.insert(target) {
                return Err(FrameworkError::InvalidAnchor);
            }
            let w = self
                .windows
                .get(&target)
                .filter(|w| w.tab == tab)
                .ok_or(FrameworkError::InvalidAnchor)?;
            current = match &w.mode {
                WindowMode::Tiled => Anchor::Tab,
                WindowMode::Floating(p) => p.anchor,
            };
        }
        Ok(())
    }
    pub fn open_float(
        &mut self,
        tab: TabId,
        buffer: BufferId,
        placement: FloatPlacement,
        focusable: bool,
    ) -> FrameworkResult<WindowId> {
        if placement.modal && !focusable {
            return Err(FrameworkError::InvalidLayout);
        }
        self.validate_anchor(tab, None, placement.anchor)?;
        let id = self.new_window(tab, buffer, WindowMode::Floating(placement), focusable)?;
        self.tabs.get_mut(&tab).unwrap().floats.push(id);
        if focusable && self.active == Some(tab) {
            let _ = self.focus(id);
        } else if focusable && self.tabs[&tab].focus.is_none() {
            self.tabs.get_mut(&tab).unwrap().focus = Some(id);
        }
        Ok(id)
    }
    pub fn set_float(&mut self, id: WindowId, placement: FloatPlacement) -> FrameworkResult<()> {
        let w = self
            .windows
            .get(&id)
            .ok_or(FrameworkError::UnknownWindow)?
            .clone();
        if placement.modal && !w.focusable {
            return Err(FrameworkError::InvalidLayout);
        }
        self.validate_anchor(w.tab, Some(id), placement.anchor)?;
        if matches!(w.mode, WindowMode::Tiled) {
            let t = self.tabs.get_mut(&w.tab).unwrap();
            self.windows.get_mut(&id).unwrap().dock_layout = t.layout.clone();
            t.layout = t.layout.take().and_then(|node| node.remove(id));
            t.floats.push(id);
        }
        self.windows.get_mut(&id).unwrap().mode = WindowMode::Floating(placement);
        Ok(())
    }
    pub fn dock(&mut self, id: WindowId) -> FrameworkResult<()> {
        let w = self
            .windows
            .get(&id)
            .ok_or(FrameworkError::UnknownWindow)?
            .clone();
        if !matches!(w.mode, WindowMode::Floating(_)) {
            return Err(FrameworkError::NotFloating);
        }
        self.windows.get_mut(&id).unwrap().mode = WindowMode::Tiled;
        self.windows.get_mut(&id).unwrap().dock_layout = None;
        let t = self.tabs.get_mut(&w.tab).unwrap();
        t.floats.retain(|f| *f != id);
        if let Some(saved) = w.dock_layout
            && saved.clone().remove(id) == t.layout
        {
            t.layout = Some(saved);
            return Ok(());
        }
        t.layout = Some(match t.layout.take() {
            None => Tile::Window(id),
            Some(old) => Tile::split(
                Axis::Horizontal,
                SplitSize::Percent(50),
                old,
                Tile::Window(id),
            ),
        });
        Ok(())
    }
}

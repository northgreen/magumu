//! 内容和布局的唯一可变目录；同步操作不借用业务运行时或跨越await
use super::*;
#[cfg(test)]
mod candidate_lifecycle_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn session_tabs_cache_releases_with_zero_leases(
            count in 3usize..16,
            switches in prop::collection::vec(any::<usize>(), 20..100),
        ) {
            let mut desktop = Desktop::default();
            let buffers = (0..count)
                .map(|_| desktop.create_buffer("", ()))
                .collect::<Vec<_>>();
            let tab = desktop.create_tab("");
            let window = desktop.add_tiled(tab, buffers[0], true).unwrap();
            let other = desktop.add_tiled(tab, buffers[0], true).unwrap();
            let mut slot = buffers[0];
            for target in buffers.iter().copied().chain(
                switches.into_iter().map(|i| buffers[i % count]),
            ) {
                desktop.replace_buffer_reference(window, slot, target).unwrap();
                slot = target;
                prop_assert!(desktop.buffer_holders.is_empty());
            }
            desktop.replace_buffer_reference(window, slot, buffers[count - 1])
                .unwrap();
            desktop.close_window_buffer(window, buffers[1]).unwrap();
            prop_assert!(!desktop.has_buffer_view(buffers[1]));
            prop_assert!(desktop.buffer(buffers[1]).is_none());
            desktop.close_window(window).unwrap();
            prop_assert_eq!(desktop.buffers.len(), 1);
            prop_assert!(desktop.has_buffer_view(buffers[0]));
            desktop.close_window(other).unwrap();
            prop_assert!(desktop.buffers.is_empty());
            prop_assert!(desktop.buffer_holders.is_empty());
        }
    }

    #[test]
    fn published_candidate_reclaims_the_live_last_buffer_once() {
        for (held, granted) in [(false, false), (false, true), (true, true)] {
            let mut live = Desktop::default();
            let buffer = live.create_buffer("ordinary", "content");
            let tab = live.create_tab("layout");
            let window = live.add_tiled(tab, buffer, true).unwrap();
            let holder = held.then(|| live.retain_buffer(buffer).unwrap());
            let mut candidate = live.clone();
            candidate.close_window(window).unwrap();
            if let Some(holder) = holder {
                candidate.release_buffer(holder);
            }
            assert!(live.window(window).is_some());
            assert!(live.buffer(buffer).is_some());
            assert!(live.take_closed_buffer_views().is_empty());
            assert!(candidate.window(window).is_none());
            assert!(candidate.buffer(buffer).is_none());
            let buffers = std::slice::from_ref(&buffer);
            live.adopt_candidate(
                &mut candidate,
                if granted { buffers } else { &[] },
            );
            assert!(live.window(window).is_none());
            assert!(live.buffer(buffer).is_none());
            assert!(live.tab(tab).unwrap().members.is_empty());
            assert_eq!(
                live.take_closed_buffer_views(),
                std::collections::BTreeSet::from([buffer])
            );
            assert!(live.take_closed_buffer_views().is_empty());
        }
    }
}
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
/// 宿主内容B的窗口管理器；关闭视图保留内容，更新内容失效全部引用窗口
pub struct Desktop<B> {
    next: u64,
    pub(super) buffers: BTreeMap<BufferId, Buffer<B>>,
    pub(super) windows: BTreeMap<WindowId, Window>,
    pub(super) tabs: BTreeMap<TabId, Tab>,
    pub(super) active: Option<TabId>,
    pub(super) invalidated: BTreeSet<WindowId>,
    pub(super) closed_buffer_views: BTreeSet<BufferId>,
    pub(super) buffer_holders: BTreeMap<u64, BufferId>,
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
            closed_buffer_views: BTreeSet::new(),
            buffer_holders: BTreeMap::new(),
        }
    }
}
impl<B> Desktop<B> {
    /// 取走真实关闭视图的内容身份；bind和切换展示保持此集合原样。
    pub fn take_closed_buffer_views(&mut self) -> BTreeSet<BufferId> {
        std::mem::take(&mut self.closed_buffer_views)
    }
    /// 查询窗口标签及回切视图持有的内容，供资源所有者判断最后视图关闭。
    pub fn has_buffer_view(&self, buffer: BufferId) -> bool {
        self.windows.values().any(|window| {
            window.buffer == buffer
                || window.buffer_views.contains_key(&buffer)
                || window
                    .buffer_tabs
                    .as_ref()
                    .is_some_and(|tabs| tabs.contains(&buffer))
        })
    }
    /// 为明确宿主所有者登记内容租约；持有者须成对调用release_buffer。
    pub fn retain_buffer(&mut self, buffer: BufferId) -> FrameworkResult<u64> {
        if !self.buffers.contains_key(&buffer) {
            return Err(FrameworkError::UnknownBuffer);
        }
        let lease = self.id();
        self.buffer_holders.insert(lease, buffer);
        Ok(lease)
    }
    /// 幂等释放宿主内容租约，并同步处理零引用关闭。
    pub fn release_buffer(&mut self, lease: u64) {
        if let Some(buffer) = self.buffer_holders.remove(&lease) {
            self.collect_released([buffer]);
        }
    }
    /// 显式关闭内容的全部窗口引用；业务资源由调用者自行排空。
    pub fn release_buffer_views(
        &mut self,
        buffer: BufferId,
    ) -> FrameworkResult<()> {
        self.release_references(buffer, None)
    }
    pub(crate) fn identity_cursor(&self) -> u64 {
        self.next
    }
    /// 已校验的候选导入几何和选定内容，不覆盖未授予候选的业务Buffer。
    pub(crate) fn adopt_candidate(
        &mut self,
        candidate: &mut Self,
        buffers: &[BufferId],
    ) {
        for id in buffers {
            if let Some(buffer) = candidate.buffers.remove(id) {
                self.buffers.insert(*id, buffer);
            }
        }
        self.buffer_holders
            .retain(|_, buffer| !buffers.contains(buffer));
        self.buffer_holders.extend(
            candidate
                .buffer_holders
                .iter()
                .filter(|(_, buffer)| buffers.contains(buffer))
                .map(|(lease, buffer)| (*lease, *buffer)),
        );
        self.next = self.next.max(candidate.next);
        let mut windows = std::mem::take(&mut candidate.windows);
        for (id, window) in &mut windows {
            if let Some(live) = self.windows.get(id) {
                window
                    .buffer_views
                    .retain(|buffer, _| buffers.contains(buffer));
                window.buffer_views.extend(
                    live.buffer_views
                        .iter()
                        .filter(|(buffer, _)| !buffers.contains(buffer))
                        .map(|(buffer, view)| (*buffer, view.clone())),
                );
            }
        }
        self.windows = windows;
        self.tabs = std::mem::take(&mut candidate.tabs);
        self.active = candidate.active;
        // 候选关闭只在发布后生效，资源所有者随后经 core 排空末视图。
        let released = std::mem::take(&mut candidate.closed_buffer_views);
        self.collect_released(released);
        self.invalidated.extend(self.windows.keys().copied());
    }
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    /// 注册拥有型内容并返回新身份；初始revision为零，不自动创建窗口
    pub fn create_buffer(
        &mut self,
        title: impl Into<String>,
        content: B,
    ) -> BufferId {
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
    /// 借用指定共享内容；未知身份返回None
    pub fn buffer(&self, id: BufferId) -> Option<&Buffer<B>> {
        self.buffers.get(&id)
    }
    /// 底层可变访问，不推进revision或发送失效通知；常规更新使用update_buffer
    pub fn buffer_mut(&mut self, id: BufferId) -> Option<&mut Buffer<B>> {
        self.buffers.get_mut(&id)
    }
    /// 同步修改内容、推进revision并失效所有引用窗口；未知身份返回UnknownBuffer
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
    /// 排空失效集合并过滤已关闭窗口；每个窗口最多返回一次
    pub fn take_invalidated(&mut self) -> Vec<WindowId> {
        std::mem::take(&mut self.invalidated)
            .into_iter()
            .filter(|id| self.windows.contains_key(id))
            .collect()
    }
    /// 按身份顺序借用全部共享内容，包括当前未展示的内容
    pub fn buffers(&self) -> impl Iterator<Item = &Buffer<B>> {
        self.buffers.values()
    }
    /// 按身份顺序借用所有Tab的窗口
    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }
    /// 借用窗口状态；关闭后返回None
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }
    /// 只开放独立视口的修改；未知身份返回UnknownWindow，边界由宿主夹紧
    pub fn viewport_mut(
        &mut self,
        id: WindowId,
    ) -> FrameworkResult<&mut Viewport> {
        Ok(&mut self
            .windows
            .get_mut(&id)
            .ok_or(FrameworkError::UnknownWindow)?
            .viewport)
    }
    pub(crate) fn set_reading_anchor(
        &mut self,
        window: WindowId,
        anchor: ReadingAnchor,
    ) {
        self.windows.get_mut(&window).unwrap().reading_anchor = Some(anchor);
    }
    pub(crate) fn map_reading_scroll(
        &mut self,
        window: WindowId,
        previous: u16,
        mapped: u16,
    ) {
        if let Some(anchor) = self
            .windows
            .get_mut(&window)
            .unwrap()
            .reading_anchor
            .as_mut()
            .filter(|anchor| anchor.mapped_scroll == previous)
        {
            anchor.mapped_scroll = mapped;
        }
    }
    /// 借用布局页；未知身份返回None
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.get(&id)
    }
    /// 按身份顺序借用全部布局页
    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.values()
    }
    /// 返回活动页；尚未创建页或已全部关闭时为None
    pub fn active_tab(&self) -> Option<TabId> {
        self.active
    }
    /// 返回模态过滤后的活动焦点；保存焦点不可用时优先返回模态窗口
    pub fn focused(&self) -> Option<WindowId> {
        self.active
            .and_then(|id| self.tabs[&id].focus)
            .filter(|id| self.eligible(*id))
            .or_else(|| self.modal())
    }
    /// 删除并归还内容；仍被窗口引用返回BufferInUse，未知身份返回UnknownBuffer
    pub fn remove_buffer(&mut self, id: BufferId) -> FrameworkResult<B> {
        if self.buffer_holders.values().any(|buffer| *buffer == id) {
            return Err(FrameworkError::BufferInUse);
        }
        if self.has_buffer_view(id) {
            return Err(FrameworkError::BufferInUse);
        }
        self.buffers
            .remove(&id)
            .map(|b| b.content)
            .ok_or(FrameworkError::UnknownBuffer)
    }
    /// 创建空布局页；仅在没有活动页时自动选中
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
                members: BTreeMap::new(),
            },
        );
        if self.active.is_none() {
            self.active = Some(id);
        }
        id
    }
    /// 切换活动页；未知页返回UnknownTab，模态阻止跨页时返回ModalBlocked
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
    /// 按身份顺序环绕切页；空目录无操作，模态错误同select_tab
    pub fn cycle_tab(&mut self, delta: isize) -> FrameworkResult<()> {
        let ids = self.tabs.keys().copied().collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(());
        }
        let index = ids
            .iter()
            .position(|id| Some(*id) == self.active)
            .unwrap_or(0);
        self.select_tab(
            ids[(index as isize + delta).rem_euclid(ids.len() as isize)
                as usize],
        )
    }
    /// 删除布局页；成员窗口及其内容引用保持存活。
    pub fn close_tab(&mut self, id: TabId) -> FrameworkResult<()> {
        let tab = self.tabs.get(&id).ok_or(FrameworkError::UnknownTab)?;
        self.preflight_detach(id, &tab.members.keys().copied().collect())?;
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
                buffer,
                buffer_tabs: None,
                buffer_views: BTreeMap::new(),
                reading_anchor: None,
                viewport: Viewport::default(),
                output_selection: OutputSelection::default(),
                focusable,
                title: None,
                options: WindowOptions::default(),
                min_width: 1,
                min_height: 1,
            },
        );
        self.tabs.get_mut(&tab).unwrap().members.insert(
            id,
            TabWindow {
                mode,
                return_focus: previous,
                dock_layout: None,
            },
        );
        Ok(id)
    }
    /// 加入平铺窗口，已有布局时左右等分；身份不存在返回UnknownTab/UnknownBuffer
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
    /// 原子替换平铺树；必须恰好覆盖该页全部平铺窗口，否则返回InvalidLayout
    pub fn set_layout(
        &mut self,
        tab: TabId,
        layout: Tile,
    ) -> FrameworkResult<()> {
        let t = self.tabs.get(&tab).ok_or(FrameworkError::UnknownTab)?;
        let expected = t
            .members
            .iter()
            .filter(|(_, member)| matches!(member.mode, WindowMode::Tiled))
            .map(|(id, _)| *id)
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
    /// 重绑内容并重置视口；身份不存在返回UnknownBuffer/UnknownWindow
    pub fn bind(
        &mut self,
        window: WindowId,
        buffer: BufferId,
    ) -> FrameworkResult<()> {
        if !self.buffers.contains_key(&buffer) {
            return Err(FrameworkError::UnknownBuffer);
        }
        self.preflight_binding(window)?;
        let w = self
            .windows
            .get_mut(&window)
            .ok_or(FrameworkError::UnknownWindow)?;
        if w.buffer == buffer {
            w.output_selection.clear();
            return Ok(());
        }
        let tabs = w.buffer_tabs.get_or_insert_with(|| vec![w.buffer]);
        if !tabs.contains(&buffer) {
            tabs.push(buffer);
        }
        // 按键捕获只属于当前展示期；源选区范围可跨内容切换保留。
        let mut selection = w.output_selection.clone();
        selection.dragging = false;
        w.buffer_views.insert(
            w.buffer,
            (w.viewport.clone(), selection, w.reading_anchor.take()),
        );
        w.buffer = buffer;
        let (viewport, mut selection, anchor) =
            w.buffer_views.get(&buffer).cloned().unwrap_or_default();
        selection.dragging = false;
        w.viewport = viewport;
        w.output_selection = selection;
        w.reading_anchor = anchor;
        Ok(())
    }
    /// 替换指定引用并展示目标，保留逐内容视图及布局。
    /// 目标已在列表中时仅切换，返回false以保留原替换位置。
    /// 原引用缺失返回InvalidLayout；回切视图随窗口及显式关闭回收。
    pub fn replace_buffer_reference(
        &mut self,
        window: WindowId,
        previous: BufferId,
        buffer: BufferId,
    ) -> FrameworkResult<bool> {
        self.check_bind(window, buffer)?;
        let view = &self.windows[&window];
        let mut tabs = view
            .buffer_tabs
            .clone()
            .unwrap_or_else(|| vec![view.buffer]);
        let index = tabs
            .iter()
            .position(|id| *id == previous)
            .ok_or(FrameworkError::InvalidLayout)?;
        if tabs.contains(&buffer) {
            if view.buffer != buffer {
                self.bind(window, buffer)?;
            }
            return Ok(previous == buffer);
        }
        tabs[index] = buffer;
        self.bind(window, buffer)?;
        self.windows.get_mut(&window).unwrap().buffer_tabs = Some(tabs);
        self.invalidated.insert(window);
        self.collect_released([previous]);
        Ok(true)
    }
    /// 声明真实内容引用；关闭页签条时释放后台视图状态。
    pub fn set_buffer_tabs(
        &mut self,
        window: WindowId,
        tabs: Option<Vec<BufferId>>,
    ) -> FrameworkResult<()> {
        if tabs.as_ref().is_some_and(|tabs| {
            tabs.iter().any(|id| !self.buffers.contains_key(id))
        }) {
            return Err(FrameworkError::UnknownBuffer);
        }
        self.preflight_binding(window)?;
        let view = self
            .windows
            .get_mut(&window)
            .ok_or(FrameworkError::UnknownWindow)?;
        let mut previous = view.buffer_tabs.clone().unwrap_or_default();
        previous.extend(view.buffer_views.keys().copied());
        view.buffer_tabs = tabs.map(|mut tabs| {
            let mut seen = BTreeSet::new();
            tabs.retain(|id| seen.insert(*id));
            if !tabs.contains(&view.buffer) {
                tabs.insert(0, view.buffer);
            }
            tabs
        });
        if view.buffer_tabs.is_none() {
            view.buffer_views.clear();
        } else if let Some(tabs) = &view.buffer_tabs {
            view.buffer_views.retain(|id, _| tabs.contains(id));
        }
        let released = previous
            .into_iter()
            .filter(|id| {
                *id != view.buffer
                    && !view
                        .buffer_tabs
                        .as_ref()
                        .is_some_and(|tabs| tabs.contains(id))
            })
            .collect::<Vec<_>>();
        self.invalidated.insert(window);
        self.collect_released(released);
        Ok(())
    }
    /// 计算相邻内容引用，绑定仍走统一bind生命周期。
    pub fn adjacent_buffer(
        &self,
        window: WindowId,
        delta: isize,
    ) -> FrameworkResult<BufferId> {
        let view = self.window(window).ok_or(FrameworkError::UnknownWindow)?;
        let Some(tabs) = &view.buffer_tabs else {
            return Ok(view.buffer);
        };
        let index = tabs.iter().position(|id| *id == view.buffer).unwrap_or(0);
        let next = (index as isize + delta).rem_euclid(tabs.len() as isize);
        Ok(tabs[next as usize])
    }
    /// 共享内容编辑后重定位所有隐藏页签的窗口局部光标。
    pub(crate) fn rebase_saved_cursors(
        &mut self,
        buffer: BufferId,
        rebase: impl Fn(usize) -> usize,
    ) {
        for window in self.windows.values_mut() {
            if let Some((view, _, _)) = window.buffer_views.get_mut(&buffer) {
                view.cursor = rebase(view.cursor);
            }
        }
    }
    /// 设置最小列/行数；未知窗口返回UnknownWindow，实际布局仍受屏幕大小限制
    pub fn set_minimum(
        &mut self,
        id: WindowId,
        width: u16,
        height: u16,
    ) -> FrameworkResult<()> {
        let w = self
            .windows
            .get_mut(&id)
            .ok_or(FrameworkError::UnknownWindow)?;
        w.min_width = width;
        w.min_height = height;
        Ok(())
    }
    /// 修改单个Window的源选区；共享Buffer的其他窗口保持原状。
    pub fn output_selection_mut(
        &mut self,
        id: WindowId,
    ) -> FrameworkResult<&mut OutputSelection> {
        self.windows
            .get_mut(&id)
            .map(|w| &mut w.output_selection)
            .ok_or(FrameworkError::UnknownWindow)
    }
    /// 设置标题覆盖和边框；不改变Buffer，未知窗口返回UnknownWindow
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
        window.options.border = border;
        Ok(())
    }
    /// 替换本窗口的视觉策略；不改变模态、焦点、Buffer和视口。
    /// 平铺窗口暂存backdrop但不应用，转为浮窗时按其当前策略绘制。
    pub fn set_window_options(
        &mut self,
        id: WindowId,
        options: WindowOptions,
    ) -> FrameworkResult<()> {
        let window = self
            .windows
            .get_mut(&id)
            .ok_or(FrameworkError::UnknownWindow)?;
        window.options = options;
        Ok(())
    }
    /// 从原窗口复制视口和装饰后分割；此后视口独立，浮窗返回NotTiled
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
        let tab = self.active_membership(id)?;
        if !matches!(self.tabs[&tab].members[&id].mode, WindowMode::Tiled) {
            return Err(FrameworkError::NotTiled);
        }
        let new =
            self.new_window(tab, w.buffer, WindowMode::Tiled, w.focusable)?;
        self.windows.get_mut(&new).unwrap().viewport = w.viewport;
        let copy = self.windows.get_mut(&new).unwrap();
        copy.title = w.title;
        copy.options = w.options;
        copy.buffer_tabs = w.buffer_tabs;
        copy.buffer_views = w.buffer_views;
        copy.reading_anchor = w.reading_anchor;
        copy.min_width = w.min_width;
        copy.min_height = w.min_height;
        let replacement =
            Tile::split(axis, size, Tile::Window(id), Tile::Window(new));
        self.tabs
            .get_mut(&tab)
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
            let member = self
                .tabs
                .get(&tab)
                .and_then(|tab| tab.members.get(&target))
                .ok_or(FrameworkError::InvalidAnchor)?;
            current = match &member.mode {
                WindowMode::Tiled => Anchor::Tab,
                WindowMode::Floating(p) => p.anchor,
            };
        }
        Ok(())
    }
    /// 创建浮窗；锚点须同页无环，模态须可聚焦，失败不分配窗口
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
        let id = self.new_window(
            tab,
            buffer,
            WindowMode::Floating(placement),
            focusable,
        )?;
        self.tabs.get_mut(&tab).unwrap().floats.push(id);
        if focusable && self.active == Some(tab) {
            let _ = self.focus(id);
        } else if focusable && self.tabs[&tab].focus.is_none() {
            self.tabs.get_mut(&tab).unwrap().focus = Some(id);
        }
        Ok(id)
    }
    /// 保留身份转为浮窗或更新位置；先验证锚点/模态再移除平铺叶
    pub fn set_float(
        &mut self,
        id: WindowId,
        placement: FloatPlacement,
    ) -> FrameworkResult<()> {
        let w = self
            .windows
            .get(&id)
            .ok_or(FrameworkError::UnknownWindow)?
            .clone();
        if placement.modal && !w.focusable {
            return Err(FrameworkError::InvalidLayout);
        }
        let tab = self.active_membership(id)?;
        self.validate_anchor(tab, Some(id), placement.anchor)?;
        if matches!(self.tabs[&tab].members[&id].mode, WindowMode::Tiled) {
            let t = self.tabs.get_mut(&tab).unwrap();
            t.members.get_mut(&id).unwrap().dock_layout = t.layout.clone();
            t.layout = t.layout.take().and_then(|node| node.remove(id));
            t.floats.push(id);
        }
        self.tabs
            .get_mut(&tab)
            .unwrap()
            .members
            .get_mut(&id)
            .unwrap()
            .mode = WindowMode::Floating(placement);
        Ok(())
    }
    /// 保留身份转为平铺；原树未改变时恢复旧位置，否则追加等分，非浮窗返回NotFloating
    pub fn dock(&mut self, id: WindowId) -> FrameworkResult<()> {
        let tab = self.active_membership(id)?;
        let member = self.tabs[&tab].members[&id].clone();
        if !matches!(member.mode, WindowMode::Floating(_)) {
            return Err(FrameworkError::NotFloating);
        }
        let t = self.tabs.get_mut(&tab).unwrap();
        t.members.get_mut(&id).unwrap().mode = WindowMode::Tiled;
        t.members.get_mut(&id).unwrap().dock_layout = None;
        t.floats.retain(|f| *f != id);
        if let Some(saved) = member.dock_layout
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

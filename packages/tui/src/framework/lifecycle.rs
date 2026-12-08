//! 原子生命周期预检与内容引用归零回收。
use super::*;
use std::collections::BTreeSet;

impl<B> Desktop<B> {
    /// 预检内容绑定，允许宿主在修改光标与动画缓存之前确认准入。
    pub fn check_bind(
        &self,
        window: WindowId,
        buffer: BufferId,
    ) -> FrameworkResult<()> {
        self.windows
            .get(&window)
            .ok_or(FrameworkError::UnknownWindow)?;
        self.buffers
            .get(&buffer)
            .ok_or(FrameworkError::UnknownBuffer)?;
        self.preflight_binding(window)
    }
    pub(super) fn close_targets(
        &self,
        window: WindowId,
    ) -> FrameworkResult<BTreeSet<WindowId>> {
        if !self.windows.contains_key(&window) {
            return Err(FrameworkError::UnknownWindow);
        }
        let mut targets = BTreeSet::from([window]);
        loop {
            let previous = targets.len();
            for tab in self.tabs.keys().copied() {
                for id in targets.clone() {
                    targets.extend(self.anchored_members(tab, id));
                }
            }
            if previous == targets.len() {
                break;
            }
        }
        for tab in self.tabs.values() {
            let local = targets
                .intersection(&tab.members.keys().copied().collect())
                .copied()
                .collect();
            self.preflight_detach(tab.id, &local)?;
        }
        Ok(targets)
    }

    pub(super) fn destroy_windows(&mut self, targets: &BTreeSet<WindowId>) {
        let tabs = self.tabs.keys().copied().collect::<Vec<_>>();
        for tab in tabs {
            self.detach_members(tab, targets);
        }
        let mut released = BTreeSet::new();
        for id in targets {
            if let Some(window) = self.windows.remove(id) {
                released.insert(window.buffer);
                released.extend(window.buffer_tabs.into_iter().flatten());
                released.extend(window.buffer_views.into_keys());
                self.invalidated.remove(id);
            }
        }
        self.collect_released(released);
    }

    /// 全部有效Window引用归零后移除内容并发布一次宿主回收通知。
    pub(super) fn collect_released(
        &mut self,
        released: impl IntoIterator<Item = BufferId>,
    ) {
        for id in released {
            if !self.has_buffer_view(id)
                && !self.buffer_holders.values().any(|buffer| *buffer == id)
                && self.buffers.remove(&id).is_some()
            {
                self.closed_buffer_views.insert(id);
            }
        }
    }

    /// 释放一个Window中的内容引用；最后引用清空时全局关闭Window。
    pub fn close_window_buffer(
        &mut self,
        window: WindowId,
        buffer: BufferId,
    ) -> FrameworkResult<()> {
        self.release_references(buffer, Some(window))
    }

    /// 内容所有者退役时释放后台回切视图；真实标签及当前视图继续持有。
    pub(crate) fn release_cached_buffer_views(&mut self, buffer: BufferId) {
        for window in self.windows.values_mut() {
            if window.buffer != buffer
                && !window
                    .buffer_tabs
                    .as_ref()
                    .is_some_and(|tabs| tabs.contains(&buffer))
            {
                window.buffer_views.remove(&buffer);
            }
        }
        self.collect_released([buffer]);
    }

    pub(super) fn release_references(
        &mut self,
        buffer: BufferId,
        only: Option<WindowId>,
    ) -> FrameworkResult<()> {
        if !self.buffers.contains_key(&buffer) {
            return Err(FrameworkError::UnknownBuffer);
        }
        if only.is_some_and(|id| !self.windows.contains_key(&id)) {
            return Err(FrameworkError::UnknownWindow);
        }
        let windows = self
            .windows
            .values()
            .filter(|w| {
                only.is_none_or(|id| w.id == id)
                    && (w.buffer == buffer
                        || w.buffer_views.contains_key(&buffer)
                        || w.buffer_tabs
                            .as_ref()
                            .is_some_and(|tabs| tabs.contains(&buffer)))
            })
            .map(|w| w.id)
            .collect::<Vec<_>>();
        let mut closing = BTreeSet::new();
        for id in &windows {
            self.preflight_binding(*id)?;
            let view = &self.windows[id];
            if view.buffer == buffer
                && view
                    .buffer_tabs
                    .as_ref()
                    .is_none_or(|tabs| tabs.iter().all(|b| *b == buffer))
            {
                closing.extend(self.close_targets(*id)?);
            }
        }
        for id in windows.iter().filter(|id| !closing.contains(id)) {
            let view = self.windows.get_mut(id).unwrap();
            let remaining = view.buffer_tabs.as_ref().map(|tabs| {
                tabs.iter()
                    .copied()
                    .filter(|b| *b != buffer)
                    .collect::<Vec<_>>()
            });
            if view.buffer == buffer {
                let next = remaining.as_ref().unwrap()[0];
                let (viewport, mut selection, anchor) =
                    view.buffer_views.get(&next).cloned().unwrap_or_default();
                selection.dragging = false;
                view.buffer = next;
                view.viewport = viewport;
                view.output_selection = selection;
                view.reading_anchor = anchor;
            }
            view.buffer_tabs = remaining;
            view.buffer_views.remove(&buffer);
            self.invalidated.insert(*id);
        }
        self.destroy_windows(&closing);
        self.collect_released([buffer]);
        Ok(())
    }

    pub(super) fn preflight_binding(
        &self,
        window: WindowId,
    ) -> FrameworkResult<()> {
        for tab in self
            .tabs
            .values()
            .filter(|t| t.members.contains_key(&window))
        {
            self.preflight_detach(tab.id, &BTreeSet::from([window]))?;
        }
        Ok(())
    }
}

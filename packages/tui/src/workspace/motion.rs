//! 动画按Window/Buffer/Scroll归属；正文只读取已提交的换行索引。
use crate::scroll_motion::Motion;
use crate::{
    Ui,
    framework::{BufferId, WindowId},
    scene::NodeId,
};
use std::{collections::BTreeMap, time::Instant};

pub(crate) type Key = (WindowId, BufferId, Option<NodeId>);
#[derive(Clone)]
pub(crate) struct Moving {
    pub motion: Motion,
    pub owner: Option<composition_core::BindingId>,
    pub scene: Option<std::sync::Arc<()>>,
    pub page: usize,
}
pub(crate) type Motions = BTreeMap<Key, Moving>;
impl Ui {
    /// 当前存在待推进的窗口动画；宿主据此启用既有帧节拍。
    pub fn scroll_active(&self) -> bool {
        !self.scroll_motions.is_empty()
    }
    pub(crate) fn finish_focused_scroll(&mut self) {
        if let Some(id) = self.desktop.focused() {
            self.finish_scroll(id);
        }
    }
    pub(crate) fn finish_all_scroll(&mut self) {
        let windows = self
            .scroll_motions
            .keys()
            .map(|key| key.0)
            .collect::<std::collections::BTreeSet<_>>();
        for window in windows {
            self.finish_scroll(window);
        }
    }
    /// 页与滚轮使用目标累加；单行、定位入口仍使用即时滚动。
    pub fn scroll_page(&mut self, delta: i32) {
        if let Some(id) = self.desktop.focused() {
            self.scroll_animated(id, None, delta);
        }
    }
    pub(crate) fn scroll_animated(
        &mut self,
        id: WindowId,
        point: Option<(u16, u16)>,
        delta: i32,
    ) {
        let settings = self.keymaps.config.scroll.unwrap_or_default();
        if !settings.enabled || settings.reduced_motion {
            self.finish_scroll(id);
            if !super::scene::scroll(self, id, point, delta) {
                self.scroll_window(id, delta);
            }
            return;
        }
        if crate::components::history_pages::page(self, id, delta)
            || super::scene::animate(self, id, point, delta)
        {
            return;
        }
        let Some(window) = self.desktop.window(id) else {
            return;
        };
        let buffer = window.buffer;
        let page = window.viewport.selection;
        let current = u32::from(window.viewport.scroll);
        let content = &self.desktop.buffer(buffer).unwrap().content;
        let owner = content.provider;
        let conversation = content.kind == crate::BufferKind::Conversation;
        let limit = u32::from(self.motion_limit(id));
        let moving = self
            .scroll_motions
            .entry((id, buffer, None))
            .or_insert_with(|| Moving {
                motion: Motion::new(current, Instant::now()),
                owner,
                scene: None,
                page,
            });
        moving.motion.retarget(delta, limit);
        let target = moving.motion.target;
        let active = moving.motion.active();
        // follow表示用户的尾部意图；Prepare在运动期间只更新目标。
        let follow = conversation
            && target == limit
            && crate::components::history_pages::at_tail(self, buffer);
        if target != current {
            self.desktop.viewport_mut(id).unwrap().follow = follow;
        }
        if !active {
            self.scroll_motions.remove(&(id, buffer, None));
        }
    }
    /// 单调时钟推进；返回值仅表示整行变化，亚行变化无需重绘。
    pub fn advance_scroll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for (key, mut moving) in std::mem::take(&mut self.scroll_motions) {
            let Some(window) = self.desktop.window(key.0) else {
                continue;
            };
            if window.buffer != key.1
                || window.viewport.selection != moving.page
            {
                continue;
            }
            let Some(content) = self.desktop.buffer(key.1) else {
                continue;
            };
            if content.content.provider != moving.owner
                || content.content.offline
            {
                continue;
            }
            if key.2.is_some() {
                changed |= super::scene::advance(self, key, &mut moving, now);
            } else {
                let old = window.viewport.scroll;
                let limit = self.motion_limit(key.0);
                if window.viewport.follow {
                    moving.motion.target = limit.into();
                }
                let next = moving.motion.tick(now, limit.into()) as u16;
                self.desktop.viewport_mut(key.0).unwrap().scroll = next;
                changed |= old != next;
            }
            if moving.motion.active() {
                self.scroll_motions.insert(key, moving);
            }
        }
        changed
    }
    /// 离开窗口时提交合法目标；已删除或换代目标直接回收。
    pub(crate) fn finish_scroll(&mut self, id: WindowId) {
        let keys = self
            .scroll_motions
            .keys()
            .copied()
            .filter(|key| key.0 == id)
            .collect::<Vec<_>>();
        for key in keys {
            let moving = self.scroll_motions.remove(&key).unwrap();
            let Some(window) = self.desktop.window(id) else {
                continue;
            };
            if window.buffer != key.1 {
                continue;
            }
            if window.viewport.selection != moving.page
                || self.desktop.buffer(key.1).is_none_or(|b| {
                    b.content.provider != moving.owner || b.content.offline
                })
            {
                continue;
            }
            if key.2.is_some() {
                super::scene::finish(self, key, &moving);
            } else {
                let limit = self.motion_limit(id);
                self.desktop.viewport_mut(id).unwrap().scroll =
                    moving.motion.target.min(limit.into()) as u16;
            }
        }
    }
    /// resize准备间隙仍使用最后成功索引坐标；新布局提交时统一映射源锚点。
    /// 即时输入的严格几何检查保持原路径，运动目标不会被暂缺的新宽度清零。
    fn motion_limit(&self, id: WindowId) -> u16 {
        let Some(window) = self.desktop.window(id) else {
            return 0;
        };
        self.scroll_bounds
            .get(&id)
            .filter(|(buffer, _, page, _)| {
                *buffer == window.buffer && *page == window.viewport.selection
            })
            .map_or(0, |(_, _, _, max)| *max)
    }
}

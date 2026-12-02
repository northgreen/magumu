//! 全局窗口与局部布局成员的挂载、移除和继承。
use super::*;
use std::collections::BTreeSet;

impl<B> Desktop<B> {
    /// 查询指定布局的成员；未挂载窗口返回None。
    pub fn member(&self, tab: TabId, window: WindowId) -> Option<&TabWindow> {
        self.tabs.get(&tab)?.members.get(&window)
    }

    /// 查询当前布局中的窗口形态。
    pub fn active_member(&self, window: WindowId) -> Option<&TabWindow> {
        self.member(self.active?, window)
    }

    pub(super) fn active_membership(
        &self,
        window: WindowId,
    ) -> FrameworkResult<TabId> {
        if !self.windows.contains_key(&window) {
            return Err(FrameworkError::UnknownWindow);
        }
        self.active
            .filter(|tab| self.member(*tab, window).is_some())
            .ok_or(FrameworkError::InactiveTab)
    }

    /// 窗口的布局引用数；与窗口持有的内容引用数分别统计。
    pub fn membership_count(&self, window: WindowId) -> usize {
        self.tabs
            .values()
            .filter(|t| t.members.contains_key(&window))
            .count()
    }

    /// 继承活动布局及Window身份；模态期间拒绝创建。
    pub fn inherit_tab(
        &mut self,
        name: impl Into<String>,
    ) -> FrameworkResult<TabId> {
        if self.modal().is_some() {
            return Err(FrameworkError::ModalBlocked);
        }
        let source = self.active.and_then(|id| self.tabs.get(&id)).cloned();
        let id = self.create_tab(name);
        if let Some(mut source) = source {
            source.id = id;
            source.name = self.tabs[&id].name.clone();
            self.tabs.insert(id, source);
        }
        Ok(id)
    }

    /// 将现存Window挂载到目标布局；同页重复挂载返回InvalidLayout。
    pub fn attach_tab_window(
        &mut self,
        tab: TabId,
        window: WindowId,
    ) -> FrameworkResult<()> {
        let view = self
            .windows
            .get(&window)
            .ok_or(FrameworkError::UnknownWindow)?;
        let target = self.tabs.get(&tab).ok_or(FrameworkError::UnknownTab)?;
        if target.members.contains_key(&window) {
            return Err(FrameworkError::InvalidLayout);
        }
        if self.modal_in(tab).is_some() {
            return Err(FrameworkError::ModalBlocked);
        }
        let focusable = view.focusable;
        let target = self.tabs.get_mut(&tab).unwrap();
        target.members.insert(
            window,
            TabWindow {
                mode: WindowMode::Tiled,
                return_focus: target.focus,
                dock_layout: None,
            },
        );
        target.layout = Some(match target.layout.take() {
            None => Tile::Window(window),
            Some(old) => Tile::split(
                Axis::Horizontal,
                SplitSize::Percent(50),
                old,
                Tile::Window(window),
            ),
        });
        if target.focus.is_none() && focusable {
            target.focus = Some(window);
        }
        Ok(())
    }

    pub(super) fn preflight_detach(
        &self,
        tab: TabId,
        targets: &BTreeSet<WindowId>,
    ) -> FrameworkResult<()> {
        if self.modal_in(tab).is_some()
            && targets.iter().any(|id| !self.pointer_eligible_in(tab, *id))
        {
            return Err(FrameworkError::ModalBlocked);
        }
        Ok(())
    }

    pub(super) fn anchored_members(
        &self,
        tab: TabId,
        window: WindowId,
    ) -> BTreeSet<WindowId> {
        let mut targets = BTreeSet::from([window]);
        loop {
            let previous = targets.len();
            for (id, member) in &self.tabs[&tab].members {
                if matches!(&member.mode, WindowMode::Floating(p)
                    if matches!(p.anchor, Anchor::Window(parent)
                        if targets.contains(&parent)))
                {
                    targets.insert(*id);
                }
            }
            if previous == targets.len() {
                return targets;
            }
        }
    }

    /// 仅释放指定Tab的成员位置；最后布局引用消失仍保留Window。
    pub fn detach_tab_window(
        &mut self,
        tab: TabId,
        window: WindowId,
    ) -> FrameworkResult<()> {
        self.tabs.get(&tab).ok_or(FrameworkError::UnknownTab)?;
        self.member(tab, window)
            .ok_or(FrameworkError::UnknownWindow)?;
        let targets = self.anchored_members(tab, window);
        self.preflight_detach(tab, &targets)?;
        self.detach_members(tab, &targets);
        Ok(())
    }

    pub(super) fn detach_members(
        &mut self,
        tab: TabId,
        targets: &BTreeSet<WindowId>,
    ) {
        let target = self.tabs.get_mut(&tab).unwrap();
        let previous = target.focus;
        let fallback = previous
            .and_then(|id| target.members.get(&id))
            .and_then(|member| member.return_focus);
        for id in targets {
            target.members.remove(id);
            target.layout =
                target.layout.take().and_then(|node| node.remove(*id));
        }
        target.floats.retain(|id| !targets.contains(id));
        if previous.is_some_and(|id| targets.contains(&id)) {
            target.focus = None;
            let focus = fallback
                .filter(|id| self.eligible_in(tab, *id))
                .or_else(|| {
                    self.ordered_floats(tab)
                        .into_iter()
                        .rev()
                        .find(|id| self.eligible_in(tab, *id))
                })
                .or_else(|| {
                    self.tabs[&tab].layout.as_ref().and_then(|node| {
                        node.windows()
                            .into_iter()
                            .find(|id| self.eligible_in(tab, *id))
                    })
                });
            self.tabs.get_mut(&tab).unwrap().focus = focus;
        }
    }
}

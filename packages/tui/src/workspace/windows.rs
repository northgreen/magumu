//! UI窗口和Tab操作，不向agent提交任务；关闭视图只清理局部缓存并保留Buffer
use super::*;
impl Ui {
    pub(crate) fn detach_focused(&mut self) -> Result<()> {
        let tab = self
            .desktop
            .active_tab()
            .ok_or_else(|| framework_error(FrameworkError::UnknownTab))?;
        let window = self
            .desktop
            .focused()
            .ok_or_else(|| framework_error(FrameworkError::UnknownWindow))?;
        self.desktop
            .detach_tab_window(tab, window)
            .map_err(framework_error)?;
        self.sync_focus();
        tracing::info!(
            event = "tui_window_detached",
            tab = tab.0,
            window = window.0,
            "移除布局成员"
        );
        Ok(())
    }
    pub(crate) fn close_current_tab(&mut self) -> Result<()> {
        let tab = self
            .desktop
            .active_tab()
            .ok_or_else(|| framework_error(FrameworkError::UnknownTab))?;
        self.desktop.close_tab(tab).map_err(framework_error)?;
        self.sync_focus();
        tracing::info!(event = "tui_tab_closed", tab = tab.0, "关闭布局页");
        Ok(())
    }
    pub(crate) fn close_focused_buffer(&mut self) -> Result<()> {
        let window = self
            .desktop
            .focused()
            .ok_or_else(|| framework_error(FrameworkError::UnknownWindow))?;
        let buffer = self.desktop.window(window).unwrap().buffer;
        self.desktop
            .close_window_buffer(window, buffer)
            .map_err(framework_error)?;
        self.sync_focus();
        Ok(())
    }
    /// 在当前窗口切换内容引用，视口沿窗口绑定路径保存和恢复。
    pub(crate) fn cycle_buffer_tab(&mut self, delta: isize) -> Result<()> {
        let window = self
            .desktop
            .focused()
            .ok_or_else(|| Error::InvalidTransition("没有焦点窗口".into()))?;
        let buffer = self
            .desktop
            .adjacent_buffer(window, delta)
            .map_err(framework_error)?;
        let index = self
            .desktop
            .window(window)
            .unwrap()
            .buffer_tabs
            .as_ref()
            .and_then(|tabs| tabs.iter().position(|id| *id == buffer))
            .unwrap_or(0);
        self.select_buffer_tab(window, index)
    }
    /// 按零基序号选择已有内容引用，鼠标和动作共享此路径。
    pub(crate) fn select_buffer_tab(
        &mut self,
        window: WindowId,
        index: usize,
    ) -> Result<()> {
        let view = self.desktop.window(window).ok_or_else(|| {
            Error::InvalidTransition("内容页签窗口已失效".into())
        })?;
        let buffer = match &view.buffer_tabs {
            Some(tabs) => tabs.get(index).copied(),
            None => (index == 0).then_some(view.buffer),
        }
        .ok_or_else(|| {
            Error::InvalidTransition(format!(
                "窗口 {} 没有第 {} 个内容页签",
                window.0,
                index + 1,
            ))
        })?;
        self.focus_window(window)?;
        self.bind_window(window, buffer)?;
        self.sync_focus();
        Ok(())
    }
    /// 在当前Tab打开详情浮窗；工具详情固定原Run/call，不随后来同名工具改变
    pub fn open_detail(
        &mut self,
        kind: BufferKind,
        modal: bool,
    ) -> Result<WindowId> {
        self.open_detail_for(kind, modal, None)
    }
    pub(crate) fn open_detail_for(
        &mut self,
        kind: BufferKind,
        modal: bool,
        requested: Option<crate::components::document::ToolRef>,
    ) -> Result<WindowId> {
        let tab = self
            .desktop
            .active_tab()
            .ok_or_else(|| Error::InvalidTransition("没有活动 Tab".into()))?;
        if kind == BufferKind::Palette {
            let panel = self
                .desktop
                .windows()
                .find(|window| {
                    self.desktop.member(tab, window.id).is_some()
                        && self.desktop.buffer(window.buffer).is_some_and(
                            |buffer| buffer.content.kind == BufferKind::Palette,
                        )
                })
                .map(|window| window.id);
            // 重复打开沿用窗口身份、查询及关闭后的返回焦点。
            if let Some(panel) = panel {
                if self.desktop.focused() != Some(panel) {
                    self.focus_window(panel)?;
                }
                return Ok(panel);
            }
            if self.desktop.modal().is_some() {
                return Err(framework_error(FrameworkError::ModalBlocked));
            }
        }
        let agent = if matches!(
            kind,
            BufferKind::Agents
                | BufferKind::Tasks
                | BufferKind::Inbox
                | BufferKind::Runtime
                | BufferKind::Buffers
                | BufferKind::Palette
        ) {
            None
        } else {
            self.focused_agent()
        };
        let reference = if matches!(kind, BufferKind::Tools | BufferKind::Diff)
        {
            let selected = self
                .desktop
                .focused()
                .filter(|id| {
                    self.desktop
                        .window(*id)
                        .and_then(|window| self.desktop.buffer(window.buffer))
                        .is_some_and(|buffer| {
                            buffer.content.kind == BufferKind::Conversation
                        })
                })
                .and_then(|id| self.selected_tools.get(&id))
                .filter(|reference| {
                    if kind == BufferKind::Tools && agent.is_some_and(|agent| {
                        crate::components::history_pages::detail::matches_visible(
                            self, agent, reference,
                        )
                    }) {
                        return true;
                    }
                    self.snapshot.tools.iter().any(|source| {
                        source.run == reference.run
                            && source.id == reference.call
                            && Some(source.agent) == agent
                            && (kind != BufferKind::Diff
                                || source.name == "fs.patch")
                    })
                })
                .cloned();
            requested.or(selected).or_else(|| {
                self.snapshot
                    .tools
                    .iter()
                    .rev()
                    .find(|source| {
                        Some(source.agent) == agent
                            && (kind != BufferKind::Diff
                                || source.name == "fs.patch")
                    })
                    .map(|source| crate::components::document::ToolRef {
                        run: source.run,
                        call: source.id.clone(),
                    })
            })
        } else {
            None
        };
        let existing = self
            .desktop
            .buffers()
            .find(|b| {
                b.content.kind == kind
                    && b.content.agent == agent
                    && b.content.tool_reference == reference
            })
            .map(|b| b.id);
        let buffer = existing.unwrap_or_else(|| {
            let mut content = AppBuffer::view(kind, agent);
            content.tool_reference = reference.clone();
            self.desktop.create_buffer(format!("{kind:?}"), content)
        });
        self.save_cursor();
        let id = self
            .desktop
            .open_float(
                tab,
                buffer,
                FloatPlacement {
                    modal: modal || kind == BufferKind::Palette,
                    align: if kind == BufferKind::Palette {
                        Align::TopLeft
                    } else {
                        Align::Center
                    },
                    offset_y: if kind == BufferKind::Palette { 2 } else { 0 },
                    offset_x: if kind == BufferKind::Palette {
                        (self.last_area.width / 10) as i16
                    } else {
                        0
                    },
                    height: Dimension::Percent(50),
                    ..Default::default()
                },
                true,
            )
            .map_err(framework_error)?;
        self.desktop
            .set_window_options(
                id,
                crate::framework::WindowOptions {
                    border: kind != BufferKind::Palette,
                    tab_bar: !matches!(
                        kind,
                        BufferKind::Palette
                            | BufferKind::Candidates
                            | BufferKind::Editor
                    ),
                    backdrop: crate::framework::Backdrop::Dim,
                    ..Default::default()
                },
            )
            .map_err(framework_error)?;
        self.focus_window(id)?;
        if let (Some(agent), Some(reference)) = (agent, reference.as_ref()) {
            crate::components::history_pages::detail::bind_visible(
                self, buffer, agent, reference,
            );
        }
        tracing::info!(
            event = "tui_float_opened",
            window = id.0,
            tab = tab.0,
            buffer = buffer.0,
            modal,
            "打开浮动窗口"
        );
        Ok(id)
    }
    /// 关闭焦点视图及附属浮层并保留共享内容；无焦点返回InvalidTransition
    pub fn close_focused(&mut self) -> Result<()> {
        if self.group_mode() == Some("group_form") {
            return self.group_close_form();
        }
        let id = self
            .desktop
            .focused()
            .ok_or_else(|| Error::InvalidTransition("没有焦点窗口".into()))?;
        self.close_window(id)
    }
    pub(crate) fn close_window(&mut self, id: WindowId) -> Result<()> {
        crate::tool_inspection::closing(self, id);
        self.save_cursor();
        let buffer = self
            .desktop
            .window(id)
            .ok_or_else(|| framework_error(FrameworkError::UnknownWindow))?
            .buffer;
        let layouts = self.desktop.membership_count(id);
        self.desktop.close_window(id).map_err(framework_error)?;
        let live = self
            .desktop
            .windows()
            .map(|window| window.id)
            .collect::<std::collections::BTreeSet<_>>();
        self.completion_views
            .retain(|(window, _), _| live.contains(window));
        self.saved_views
            .retain(|(window, _), _| live.contains(window));
        self.window_agents.retain(|window, _| live.contains(window));
        self.agent_slots
            .retain(|(window, _), _| live.contains(window));
        self.candidate_window =
            self.candidate_window.filter(|window| live.contains(window));
        self.sync_focus();
        tracing::info!(
            event = "tui_window_closed",
            window = id.0,
            buffer = buffer.0,
            layouts,
            "窗口已全局关闭"
        );
        Ok(())
    }
    /// 等分当前平铺窗口并聚焦新视图，复制初始光标/候选后各自独立
    pub fn split_focused(&mut self, axis: Axis) -> Result<WindowId> {
        self.save_cursor();
        let id = self
            .desktop
            .focused()
            .ok_or_else(|| Error::InvalidTransition("没有焦点窗口".into()))?;
        let new = self
            .desktop
            .split(id, axis, SplitSize::Percent(50))
            .map_err(framework_error)?;
        if let Some(agent) = self.window_agents.get(&id).copied() {
            self.window_agents.insert(new, agent);
        }
        let buffer = self.desktop.window(id).unwrap().buffer;
        let kind = self.desktop.buffer(buffer).unwrap().content.kind;
        if matches!(
            kind,
            BufferKind::Conversation | BufferKind::Mail | BufferKind::Editor
        ) {
            self.agent_slots.insert((new, kind), buffer);
        }
        // 分屏继承后台内容引用，也继承对应导航槽，切换时成对替换。
        for kind in [BufferKind::Conversation, BufferKind::Mail] {
            if let Some(buffer) = self.agent_slots.get(&(id, kind)).copied()
                && self.desktop.window(new).unwrap().holds_buffer(buffer)
            {
                self.agent_slots.insert((new, kind), buffer);
            }
        }
        if let Some(completion) =
            self.completion_views.get(&(id, buffer)).cloned()
        {
            self.completion_views.insert((new, buffer), completion);
        }
        self.focus_window(new)?;
        tracing::info!(
            event = "tui_window_split",
            source = id.0,
            window = new.0,
            buffer = self.desktop.window(new).unwrap().buffer.0,
            axis = ?axis,
            "窗口分割完成"
        );
        Ok(new)
    }
    /// 保持Window/Buffer身份切换平铺和浮动，恢复当前视图操作缓存
    pub fn toggle_float(&mut self) -> Result<()> {
        self.save_cursor();
        let id = self
            .desktop
            .focused()
            .ok_or_else(|| Error::InvalidTransition("没有焦点窗口".into()))?;
        if matches!(
            self.desktop.active_member(id).map(|member| &member.mode),
            Some(WindowMode::Floating(_))
        ) {
            self.desktop.dock(id)
        } else {
            self.desktop.set_float(id, FloatPlacement::default())
        }
        .map_err(framework_error)?;
        self.sync_focus();
        let w = self.desktop.window(id).unwrap();
        tracing::info!(
            event = "tui_window_mode_changed",
            window = id.0,
            buffer = w.buffer.0,
            floating = matches!(
                self.desktop.active_member(id).map(|member| &member.mode),
                Some(WindowMode::Floating(_))
            ),
            "窗口布局形态已切换"
        );
        Ok(())
    }
    /// 新页引用当前Buffer并共享概览/状态栏；模态时拒绝，不新建业务agent
    pub fn new_tab(&mut self) -> Result<()> {
        if self.desktop.modal().is_some() {
            return Err(framework_error(FrameworkError::ModalBlocked));
        }
        self.finish_all_scroll();
        self.save_cursor();
        let tab = self
            .desktop
            .inherit_tab(format!("Tab {}", self.desktop.tabs().count() + 1))
            .map_err(framework_error)?;
        self.desktop.select_tab(tab).map_err(framework_error)?;
        self.sync_focus();
        tracing::info!(
            event = "tui_tab_created",
            tab = tab.0,
            window = self.desktop.focused().map(|id| id.0),
            buffer = self
                .desktop
                .focused()
                .and_then(|id| self.desktop.window(id))
                .map(|w| w.buffer.0),
            "创建Tab"
        );
        Ok(())
    }
    /// 环绕切页并恢复焦点缓存；delta为页数，负数向前
    pub fn cycle_tab(&mut self, delta: isize) -> Result<()> {
        self.finish_all_scroll();
        self.save_cursor();
        self.desktop.cycle_tab(delta).map_err(framework_error)?;
        self.sync_focus();
        if let Some(tab) = self.desktop.active_tab() {
            tracing::info!(event = "tui_tab_selected", tab = tab.0, "切换Tab");
        }
        Ok(())
    }
}

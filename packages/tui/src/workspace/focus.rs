//! 切焦点前保存窗口光标，切换后恢复操作缓存；共享草稿不随焦点复制
use super::*;
impl Ui {
    pub(crate) fn save_cursor(&mut self) {
        let Some(id) = self.desktop.focused() else {
            return;
        };
        let Some(w) = self.desktop.window(id) else {
            return;
        };
        let buffer = w.buffer;
        let Some(pane) = self
            .desktop
            .buffer(buffer)
            .and_then(|b| b.content.pane.as_ref())
        else {
            return;
        };
        let (cursor, selection, completion) = (
            pane.editor.cursor,
            pane.completion.selected,
            pane.completion.clone(),
        );
        self.completion_views.insert((id, buffer), completion);
        let view = self.desktop.viewport_mut(id).unwrap();
        view.cursor = cursor;
        view.selection = selection;
    }
    pub(crate) fn sync_focus(&mut self) {
        let Some(id) = self.desktop.focused() else {
            return;
        };
        let w = self.desktop.window(id).unwrap().clone();
        let mut completion = self
            .completion_views
            .get(&(id, w.buffer))
            .cloned()
            .unwrap_or_default();
        completion.catalogue = self.commands.clone();
        let buffer = &mut self.desktop.buffer_mut(w.buffer).unwrap().content;
        self.view = buffer.kind.view().unwrap_or(View::Agents);
        if let Some(pane) = &mut buffer.pane {
            let mut cursor = w.viewport.cursor.min(pane.editor.text.len());
            while !pane.editor.text.is_char_boundary(cursor) {
                cursor -= 1;
            }
            pane.editor.cursor = cursor;
            pane.completion = completion;
            pane.completion.selected = w.viewport.selection;
        }
        match buffer.kind {
            BufferKind::Agents => {}
            BufferKind::Tasks => self.selected_task = w.viewport.selection,
            BufferKind::Inbox => {
                self.selected_interaction = w.viewport.selection
            }
            _ => {}
        }
        if let Some(agent) = buffer
            .agent
            .filter(|agent| self.snapshot.agents.contains_key(agent))
        {
            self.window_agents.insert(id, agent);
        }
        let retired = buffer
            .agent
            .is_some_and(|agent| !self.snapshot.agents.contains_key(&agent));
        if retired {
            self.window_agents.remove(&id);
            self.notify(
                crate::notifications::Level::Info,
                "Agent 已销毁，当前内容和草稿以只读方式保留",
            );
        }
        if let Some(agent) = self.focused_agent()
            && let Some(index) =
                self.snapshot.agents.keys().position(|id| *id == agent)
        {
            self.selected_agent = index;
        }
    }
    /// 聚焦指定窗口并同步业务选择；框架错误转InvalidTransition，不记录正文
    pub fn focus_window(&mut self, id: WindowId) -> Result<()> {
        if self.desktop.focused() != Some(id) {
            self.finish_focused_scroll();
        }
        self.save_cursor();
        self.desktop.focus(id).map_err(framework_error)?;
        self.sync_focus();
        if let Some(w) = self.desktop.window(id) {
            tracing::info!(
                event = "tui_focus_changed",
                window = id.0,
                tab = self.desktop.active_tab().map(|tab| tab.0),
                buffer = w.buffer.0,
                "窗口焦点已切换"
            );
        }
        Ok(())
    }
    /// 在模态允许范围环绕切焦点，保存/恢复各视图的编辑缓存
    pub fn cycle_focus(&mut self, delta: isize) -> Result<()> {
        self.finish_focused_scroll();
        self.save_cursor();
        self.desktop.cycle_focus(delta).map_err(framework_error)?;
        self.sync_focus();
        Ok(())
    }
    /// 将业务内容绑定到初始会话窗口，保留当前Tab、焦点及布局。
    /// 目标销毁后返回InvalidTransition；detach保留目标身份。
    pub fn select_view(&mut self, view: View) -> Result<()> {
        if self.desktop.modal().is_some() {
            return Err(framework_error(FrameworkError::ModalBlocked));
        }
        let window = self
            .default_view_window
            .filter(|id| self.desktop.window(*id).is_some())
            .ok_or_else(|| {
                Error::InvalidTransition(
                    "默认业务视图窗口已关闭，请重新打开或切换视图".into(),
                )
            })?;
        self.desktop
            .check_bind(window, self.desktop.window(window).unwrap().buffer)
            .map_err(framework_error)?;
        let buffer = match view {
            View::Agents => {
                let agent = self
                    .desktop
                    .window(window)
                    .and_then(|w| self.desktop.buffer(w.buffer))
                    .and_then(|b| b.content.agent)
                    .or_else(|| self.window_agents.get(&window).copied())
                    .filter(|id| self.snapshot.agents.contains_key(id));
                if let Some(agent) = agent {
                    self.ensure_agent_buffers(agent);
                    self.agent_buffers[&agent].conversation
                } else {
                    self.current_agent_buffers()
                        .ok_or_else(|| {
                            Error::InvalidTransition("没有会话内容".into())
                        })?
                        .conversation
                }
            }
            View::Tasks => self.ensure_shared_buffer(BufferKind::Tasks),
            View::Inbox => self.ensure_shared_buffer(BufferKind::Inbox),
            View::Components => self.ensure_shared_buffer(BufferKind::Runtime),
        };
        self.bind_window(window, buffer)?;
        self.sync_focus();
        tracing::info!(
            event = "tui_view_selected",
            window = window.0,
            buffer = buffer.0,
            tab = self.desktop.active_tab().map(|tab| tab.0),
            view = ?view,
            "切换窗口内容"
        );
        Ok(())
    }
    /// 在有效索引内移动；默认会话与输入框同步选择，分屏保留独立身份。
    pub fn navigate_agent(&mut self, delta: isize) {
        if self.snapshot.agents.is_empty() {
            return;
        }
        let directory = self.focused_kind() == Some(BufferKind::Agents);
        let current = if directory {
            self.desktop
                .focused()
                .and_then(|id| self.desktop.window(id))
                .map_or(self.selected_agent, |window| window.viewport.selection)
        } else {
            self.focused_agent()
                .and_then(|agent| {
                    self.snapshot.agents.keys().position(|id| *id == agent)
                })
                .unwrap_or(self.selected_agent)
        };
        let index = current
            .saturating_add_signed(delta)
            .min(self.snapshot.agents.len() - 1);
        if let Err(error) = self.select_agent(index, directory) {
            self.notify(crate::notifications::Level::Error, error.to_string());
        }
    }
    /// 统一提交Agent选择；绑定成功后同步目录，保留其他窗口身份。
    pub(crate) fn select_agent(
        &mut self,
        index: usize,
        directory: bool,
    ) -> Result<()> {
        let Some(agent) = self.snapshot.agents.keys().nth(index).copied()
        else {
            return Ok(());
        };
        let target = if directory {
            let window = self
                .default_view_window
                .filter(|id| self.desktop.window(*id).is_some())
                .ok_or_else(|| {
                    Error::InvalidTransition(
                        "默认业务视图窗口已关闭，请重新打开或切换视图".into(),
                    )
                })?;
            Some((window, BufferKind::Conversation))
        } else {
            self.desktop.focused().and_then(|id| {
                let kind = self.focused_kind()?;
                matches!(
                    kind,
                    BufferKind::Conversation
                        | BufferKind::Mail
                        | BufferKind::Editor
                )
                .then_some((id, kind))
            })
        };
        let companion = self.agent_selection_companion(target);
        // 同时预检会话与输入，避免仅切换其中一处后才发现模态冲突。
        for (id, _) in target.into_iter().chain(companion) {
            self.desktop
                .check_bind(id, self.desktop.window(id).unwrap().buffer)
                .map_err(framework_error)?;
        }
        self.save_cursor();
        self.ensure_agent_buffers(agent);
        let b = self.agent_buffers[&agent];
        for (id, kind) in target.into_iter().chain(companion) {
            if matches!(kind, BufferKind::Conversation | BufferKind::Mail) {
                let (other, buffer) = if kind == BufferKind::Mail {
                    (BufferKind::Conversation, b.conversation)
                } else {
                    (BufferKind::Mail, b.mail)
                };
                self.replace_agent_background(id, other, buffer)?;
            }
            self.switch_agent_buffer(
                id,
                kind,
                if kind == BufferKind::Editor {
                    b.editor
                } else if kind == BufferKind::Mail {
                    b.mail
                } else {
                    b.conversation
                },
            )?;
        }
        self.desktop
            .buffer_mut(b.editor)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap()
            .unread = 0;
        self.sync_focus();
        self.selected_agent = index;
        self.sidebar
            .select(crate::state::sidebar::Target::Agent(agent));
        let rails = self
            .desktop
            .windows()
            .filter(|w| {
                self.desktop.active_member(w.id).is_some()
                    && self.desktop.buffer(w.buffer).unwrap().content.kind
                        == BufferKind::Agents
            })
            .map(|w| w.id)
            .collect::<Vec<_>>();
        for id in rails {
            let target = crate::state::sidebar::Target::Agent(agent);
            if let Some(index) = self
                .sidebar
                .targets(&self.snapshot)
                .iter()
                .position(|item| *item == target)
            {
                self.desktop.viewport_mut(id).unwrap().selection = index;
            }
        }
        Ok(())
    }
    /// 会话选择同步底部输入，默认输入导航同步当前会话正文。
    fn agent_selection_companion(
        &self,
        target: Option<(WindowId, BufferKind)>,
    ) -> Option<(WindowId, BufferKind)> {
        let (window, kind) = target?;
        let (companion, kind) = match kind {
            BufferKind::Conversation | BufferKind::Mail => {
                (self.default_input_window?, BufferKind::Editor)
            }
            BufferKind::Editor if Some(window) == self.default_input_window => {
                let main = self.default_view_window?;
                let buffer = self.desktop.window(main)?.buffer;
                let kind = self.desktop.buffer(buffer)?.content.kind;
                if !matches!(kind, BufferKind::Conversation | BufferKind::Mail)
                {
                    return None;
                }
                (main, kind)
            }
            _ => return None,
        };
        let buffer = self.desktop.window(companion)?.buffer;
        (self.desktop.buffer(buffer)?.content.kind == kind)
            .then_some((companion, kind))
    }
    fn replace_agent_background(
        &mut self,
        window: WindowId,
        kind: BufferKind,
        buffer: BufferId,
    ) -> Result<()> {
        let Some(previous) = self.agent_slots.get(&(window, kind)).copied()
        else {
            return Ok(());
        };
        let Some(tabs) = self
            .desktop
            .window(window)
            .and_then(|view| view.buffer_tabs.clone())
        else {
            return Ok(());
        };
        if tabs.contains(&buffer) {
            return Ok(());
        }
        if !tabs.contains(&previous) {
            return Ok(());
        }
        let current = self.desktop.window(window).unwrap().buffer;
        self.save_cursor();
        self.finish_scroll(window);
        self.desktop
            .replace_buffer_reference(window, previous, buffer)
            .map_err(framework_error)?;
        if current != previous {
            self.bind_window(window, current)?;
        }
        self.agent_slots.insert((window, kind), buffer);
        Ok(())
    }
    /// 导航替换业务记录的位置；已有显式标签只激活并保留原位置。
    fn switch_agent_buffer(
        &mut self,
        window: WindowId,
        kind: BufferKind,
        buffer: BufferId,
    ) -> Result<()> {
        let current = self.desktop.window(window).unwrap().buffer;
        let previous = self
            .agent_slots
            .get(&(window, kind))
            .copied()
            .unwrap_or(current);
        self.desktop
            .check_bind(window, buffer)
            .map_err(framework_error)?;
        let view = self.desktop.window(window).unwrap();
        if previous != view.buffer
            && !view
                .buffer_tabs
                .as_ref()
                .is_some_and(|tabs| tabs.contains(&previous))
        {
            self.bind_window(window, buffer)?;
            self.agent_slots.insert((window, kind), buffer);
            return Ok(());
        }
        self.save_cursor();
        self.finish_scroll(window);
        let replaced = self
            .desktop
            .replace_buffer_reference(window, previous, buffer)
            .map_err(framework_error)?;
        self.agent_slots
            .insert((window, kind), if replaced { buffer } else { previous });
        if let Some(agent) = self
            .desktop
            .buffer(buffer)
            .and_then(|buffer| buffer.content.agent)
            .filter(|id| self.snapshot.agents.contains_key(id))
        {
            self.window_agents.insert(window, agent);
        }
        if self.desktop.focused() == Some(window) {
            self.sync_focus();
        }
        Ok(())
    }
    /// 聚焦当前agent输入；模态内新建更高层输入浮窗，无活动Tab返回InvalidTransition
    pub fn focus_editor(&mut self) -> Result<()> {
        let Some(tab) = self.desktop.active_tab() else {
            return Err(Error::InvalidTransition("没有活动 Tab".into()));
        };
        let editor = self
            .current_agent_buffers()
            .ok_or_else(|| {
                Error::InvalidTransition("没有可用的输入内容".into())
            })?
            .editor;
        if let Some(modal) = self.desktop.modal() {
            let layer = match &self.desktop.active_member(modal).unwrap().mode {
                WindowMode::Floating(p) => p.layer.saturating_add(1),
                _ => 101,
            };
            self.save_cursor();
            let id = self
                .desktop
                .open_float(
                    tab,
                    editor,
                    FloatPlacement {
                        anchor: Anchor::Window(modal),
                        align: Align::BottomRight,
                        width: Dimension::Percent(100),
                        height: Dimension::Cells(5),
                        layer,
                        ..Default::default()
                    },
                    true,
                )
                .map_err(framework_error)?;
            let options = self.desktop.window(id).unwrap().options;
            self.desktop
                .set_window_options(
                    id,
                    WindowOptions {
                        tab_bar: false,
                        ..options
                    },
                )
                .map_err(framework_error)?;
            self.agent_slots.insert((id, BufferKind::Editor), editor);
            return self.focus_window(id);
        }
        let found = self
            .desktop
            .windows()
            .find(|w| {
                self.desktop.member(tab, w.id).is_some() && w.buffer == editor
            })
            .map(|w| w.id);
        if let Some(id) = found {
            self.bind_window(id, editor)?;
            return self.focus_window(id);
        }
        if let Some(id) = self
            .default_input_window
            .filter(|id| self.desktop.member(tab, *id).is_some())
        {
            self.switch_agent_buffer(id, BufferKind::Editor, editor)?;
            return self.focus_window(id);
        }
        let id = self
            .desktop
            .open_float(tab, editor, FloatPlacement::default(), true)
            .map_err(framework_error)?;
        let options = self.desktop.window(id).unwrap().options;
        self.desktop
            .set_window_options(
                id,
                WindowOptions {
                    tab_bar: false,
                    ..options
                },
            )
            .map_err(framework_error)?;
        self.agent_slots.insert((id, BufferKind::Editor), editor);
        self.focus_window(id)
    }
}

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
            BufferKind::Tasks => self.selected_task = w.viewport.selection,
            BufferKind::Inbox => {
                self.selected_interaction = w.viewport.selection
            }
            _ => {}
        }
        if let Some(agent) = buffer.agent {
            self.window_agents.insert(id, agent);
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
                Error::InvalidTransition("默认业务视图窗口已关闭或缺失".into())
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
                    .unwrap_or(0);
                self.ensure_agent_buffers(agent);
                self.agent_buffers[&agent].conversation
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
    /// 在有效agent索引内移动，重绑相关输入/会话视图并恢复其独立视口
    pub fn navigate_agent(&mut self, delta: isize) {
        if self.snapshot.agents.is_empty() {
            return;
        }
        self.save_cursor();
        if let Some(current) = self.focused_agent().and_then(|agent| {
            self.snapshot.agents.keys().position(|id| *id == agent)
        }) {
            self.selected_agent = current;
        }
        self.selected_agent = (self.selected_agent as isize + delta)
            .clamp(0, self.snapshot.agents.len().saturating_sub(1) as isize)
            as usize;
        let agent = *self
            .snapshot
            .agents
            .keys()
            .nth(self.selected_agent)
            .unwrap();
        self.ensure_agent_buffers(agent);
        let b = self.agent_buffers[&agent];
        if let Some(id) = self.desktop.focused()
            && self
                .desktop
                .window(id)
                .and_then(|w| self.desktop.buffer(w.buffer))
                .is_some_and(|b| {
                    matches!(
                        b.content.kind,
                        BufferKind::Conversation | BufferKind::Editor
                    )
                })
        {
            let kind = self
                .desktop
                .buffer(self.desktop.window(id).unwrap().buffer)
                .unwrap()
                .content
                .kind;
            let _ = self.bind_window(
                id,
                if kind == BufferKind::Editor {
                    b.editor
                } else {
                    b.conversation
                },
            );
        }
        self.desktop
            .buffer_mut(b.editor)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap()
            .unread = 0;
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
            self.desktop.viewport_mut(id).unwrap().selection =
                self.selected_agent;
        }
        self.sync_focus();
    }
    /// 聚焦当前agent输入；模态内新建更高层输入浮窗，无活动Tab返回InvalidTransition
    pub fn focus_editor(&mut self) -> Result<()> {
        let Some(tab) = self.desktop.active_tab() else {
            return Err(Error::InvalidTransition("没有活动 Tab".into()));
        };
        let agent = self.focused_agent().unwrap_or(0);
        self.ensure_agent_buffers(agent);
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
                    self.agent_buffers[&agent].editor,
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
            return self.focus_window(id);
        }
        let editor = self.agent_buffers[&agent].editor;
        let found = self
            .desktop
            .windows()
            .find(|w| {
                self.desktop.member(tab, w.id).is_some() && w.buffer == editor
            })
            .map(|w| w.id);
        if let Some(id) = found {
            self.bind_window(id, self.agent_buffers[&agent].editor)?;
            return self.focus_window(id);
        }
        let id = self
            .desktop
            .open_float(
                tab,
                self.agent_buffers[&agent].editor,
                FloatPlacement::default(),
                true,
            )
            .map_err(framework_error)?;
        self.focus_window(id)
    }
}

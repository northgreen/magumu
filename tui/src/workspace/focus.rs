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
        if let Some(view) = buffer.kind.view() {
            self.view = view;
        }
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
            BufferKind::Inbox => self.selected_interaction = w.viewport.selection,
            _ => {}
        }
        if let Some(agent) = self.focused_agent()
            && let Some(index) = self.snapshot.agents.keys().position(|id| *id == agent)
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
                tab = w.tab.0,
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
    /// 选择默认业务Tab并聚焦其输入或主窗口；模态阻止时保留当前页
    pub fn select_view(&mut self, view: View) -> Result<()> {
        self.finish_all_scroll();
        self.save_cursor();
        let index = match view {
            View::Agents => 0,
            View::Tasks => 1,
            View::Inbox => 2,
            View::Components => 3,
        };
        let defaults = self.defaults[index];
        self.desktop
            .select_tab(defaults.tab)
            .map_err(framework_error)?;
        self.view = view;
        let target = if view == View::Agents {
            defaults.input
        } else {
            defaults.main
        };
        if self.desktop.window(target).is_some() {
            self.desktop.focus(target).map_err(framework_error)?;
        }
        self.sync_focus();
        tracing::info!(
            event = "tui_tab_selected",
            tab = defaults.tab.0,
            "切换默认Tab"
        );
        Ok(())
    }
    /// 在有效agent索引内移动，重绑相关输入/会话视图并恢复其独立视口
    pub fn navigate_agent(&mut self, delta: isize) {
        if self.snapshot.agents.is_empty() {
            return;
        }
        self.save_cursor();
        if let Some(current) = self
            .focused_agent()
            .and_then(|agent| self.snapshot.agents.keys().position(|id| *id == agent))
        {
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
        let paired = self
            .defaults
            .iter()
            .find(|d| Some(d.tab) == self.desktop.active_tab())
            .is_some_and(|d| {
                self.desktop.focused() == Some(d.main) || self.desktop.focused() == Some(d.input)
            })
            || matches!(
                self.focused_kind(),
                Some(
                    BufferKind::Agents
                        | BufferKind::Tasks
                        | BufferKind::Inbox
                        | BufferKind::Runtime
                )
            );
        if let Some(d) = self
            .defaults
            .iter()
            .find(|d| Some(d.tab) == self.desktop.active_tab())
            .copied()
            .filter(|_| paired)
        {
            if self
                .desktop
                .window(d.main)
                .and_then(|w| self.desktop.buffer(w.buffer))
                .is_some_and(|b| b.content.kind == BufferKind::Conversation)
            {
                let _ = self.bind_window(d.main, b.conversation);
            }
            if self.desktop.window(d.input).is_some() {
                let _ = self.bind_window(d.input, b.editor);
            }
        }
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
                Some(w.tab) == self.desktop.active_tab()
                    && self.desktop.buffer(w.buffer).unwrap().content.kind == BufferKind::Agents
            })
            .map(|w| w.id)
            .collect::<Vec<_>>();
        for id in rails {
            self.desktop.viewport_mut(id).unwrap().selection = self.selected_agent;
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
            let layer = match &self.desktop.window(modal).unwrap().mode {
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
        let found = self
            .defaults
            .iter()
            .find(|d| d.tab == tab)
            .map(|d| d.input)
            .filter(|id| {
                self.desktop.window(*id).is_some_and(|w| {
                    self.desktop.buffer(w.buffer).unwrap().content.kind == BufferKind::Editor
                })
            })
            .or_else(|| {
                self.desktop
                    .windows()
                    .find(|w| {
                        w.tab == tab
                            && self.desktop.buffer(w.buffer).unwrap().content.kind
                                == BufferKind::Editor
                    })
                    .map(|w| w.id)
            });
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

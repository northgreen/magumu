//! UI窗口和Tab操作，不向agent提交任务；关闭视图只清理局部缓存并保留Buffer
use super::*;
impl Ui {
    /// 在当前Tab打开详情浮窗；工具详情固定原Run/call，不随后来同名工具改变
    pub fn open_detail(&mut self, kind: BufferKind, modal: bool) -> Result<WindowId> {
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
        let agent = if matches!(
            kind,
            BufferKind::Agents
                | BufferKind::Tasks
                | BufferKind::Inbox
                | BufferKind::Runtime
                | BufferKind::Buffers
        ) {
            None
        } else {
            self.focused_agent()
        };
        let reference = if matches!(kind, BufferKind::Tools | BufferKind::Diff) {
            let selected = self
                .desktop
                .focused()
                .filter(|id| {
                    self.desktop
                        .window(*id)
                        .and_then(|window| self.desktop.buffer(window.buffer))
                        .is_some_and(|buffer| buffer.content.kind == BufferKind::Conversation)
                })
                .and_then(|id| self.selected_tools.get(&id))
                .filter(|reference| {
                    self.snapshot.tools.iter().any(|source| {
                        source.run == reference.run
                            && source.id == reference.call
                            && Some(source.agent) == agent
                            && (kind != BufferKind::Diff || source.name == "fs.patch")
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
                            && (kind != BufferKind::Diff || source.name == "fs.patch")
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
            content.tool_reference = reference;
            self.desktop.create_buffer(format!("{kind:?}"), content)
        });
        self.save_cursor();
        let id = self
            .desktop
            .open_float(
                tab,
                buffer,
                FloatPlacement {
                    modal,
                    ..Default::default()
                },
                true,
            )
            .map_err(framework_error)?;
        self.desktop
            .set_window_options(
                id,
                crate::framework::WindowOptions {
                    backdrop: crate::framework::Backdrop::Dim,
                    ..Default::default()
                },
            )
            .map_err(framework_error)?;
        self.focus_window(id)?;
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
        let id = self
            .desktop
            .focused()
            .ok_or_else(|| Error::InvalidTransition("没有焦点窗口".into()))?;
        self.close_window(id)
    }
    pub(crate) fn close_window(&mut self, id: WindowId) -> Result<()> {
        self.save_cursor();
        let buffer = self
            .desktop
            .window(id)
            .ok_or_else(|| framework_error(FrameworkError::UnknownWindow))?
            .buffer;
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
        self.candidate_window = self.candidate_window.filter(|window| live.contains(window));
        self.sync_focus();
        tracing::info!(
            event = "tui_window_closed",
            window = id.0,
            buffer = buffer.0,
            "窗口已关闭，Buffer保留"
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
        let buffer = self.desktop.window(id).unwrap().buffer;
        if let Some(completion) = self.completion_views.get(&(id, buffer)).cloned() {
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
            self.desktop.window(id).unwrap().mode,
            WindowMode::Floating(_)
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
            floating = matches!(w.mode, WindowMode::Floating(_)),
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
        let buffer = self
            .desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
            .map(|w| w.buffer)
            .unwrap_or_else(|| {
                self.agent_buffers
                    .get(&self.focused_agent().unwrap_or(0))
                    .unwrap_or(&self.agent_buffers[&0])
                    .conversation
            });
        let tab = self
            .desktop
            .create_tab(format!("Tab {}", self.desktop.tabs().count() + 1));
        let id = self
            .desktop
            .add_tiled(tab, buffer, true)
            .map_err(framework_error)?;
        let header = self
            .desktop
            .add_tiled(tab, self.shared_buffers[&(BufferKind::Header as u8)], false)
            .map_err(framework_error)?;
        let footer = self
            .desktop
            .add_tiled(tab, self.shared_buffers[&(BufferKind::Status as u8)], false)
            .map_err(framework_error)?;
        for window in [id, header, footer] {
            let chrome = window != id;
            self.desktop
                .set_window_options(
                    window,
                    WindowOptions {
                        border: false,
                        title: !chrome,
                        separator: !chrome,
                        backdrop: Backdrop::None,
                    },
                )
                .map_err(framework_error)?;
        }
        self.desktop
            .set_layout(
                tab,
                Tile::split(
                    Axis::Vertical,
                    SplitSize::First(2),
                    Tile::Window(header),
                    Tile::split(
                        Axis::Vertical,
                        SplitSize::Second(2),
                        Tile::Window(id),
                        Tile::Window(footer),
                    ),
                ),
            )
            .map_err(framework_error)?;
        self.desktop.select_tab(tab).map_err(framework_error)?;
        self.focus_window(id)?;
        tracing::info!(
            event = "tui_tab_created",
            tab = tab.0,
            window = id.0,
            buffer = buffer.0,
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
    pub(crate) fn layout_command(&mut self, name: &str, argument: Option<&str>) -> Result<bool> {
        match name {
            "/vsplit" => {
                self.split_focused(Axis::Horizontal)?;
            }
            "/split" => {
                self.split_focused(Axis::Vertical)?;
            }
            "/float" => self.toggle_float()?,
            "/close" => self.close_focused()?,
            "/tabnew" => self.new_tab()?,
            "/tabnext" => self.cycle_tab(1)?,
            "/tabprev" => self.cycle_tab(-1)?,
            "/window" => {
                let id = argument
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(|| Error::InvalidArguments("/window 窗口ID".into()))?;
                self.focus_window(WindowId(id))?;
            }
            "/buffer" => {
                let id = argument
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(|| Error::InvalidArguments("/buffer BufferID".into()))?;
                let window = self
                    .desktop
                    .focused()
                    .ok_or_else(|| Error::InvalidTransition("没有焦点窗口".into()))?;
                self.bind_window(window, BufferId(id))?;
                self.sync_focus();
            }
            "/buffers" => {
                self.open_detail(BufferKind::Buffers, false)?;
            }
            _ => return Ok(false),
        }
        self.message = "窗口操作已完成 · Ctrl+W 后接 v/s/w/c/f/t/n/p/i".into();
        Ok(true)
    }
}

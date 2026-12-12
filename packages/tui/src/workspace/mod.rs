//! agent 业务到通用窗口框架的适配；框架不依赖这些内容类型
mod bootstrap;
#[cfg(test)]
mod bootstrap_binding;
#[cfg(test)]
mod buffer_tabs_tests;
pub(crate) mod buffers;
mod focus;
mod input;
pub(crate) mod motion;
#[cfg(test)]
mod motion_tests;
pub(crate) mod scene;
pub(crate) mod selection;
#[cfg(test)]
mod session_tabs_tests;
mod windows;
use crate::{
    framework::*,
    state::{Pane, Ui, View},
};
use crate::{render::content::ContentItem, scene::text::Line};
use magumu_session_api::{Error, Id, Result};

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.buffer.kind", version = 3)]
/// 内容投影类别，不代表Tab身份或业务权限
pub enum BufferKind {
    /// 全局概览栏
    Header,
    /// 状态提示栏
    Status,
    /// agent目录
    Agents,
    /// agent会话原文与工具卡片
    Conversation,
    /// agent共享输入草稿
    Editor,
    /// 任务目录
    Tasks,
    /// 授权与提问
    Inbox,
    /// 组件运行时状态
    Runtime,
    /// 固定历史工具详情
    Tools,
    /// 固定补丁调用的差异预览
    Diff,
    /// 上下文摘要
    Summary,
    /// 提示词预览
    Prompt,
    /// 独立命令面板筛选
    Palette,
    /// 首个斜杠命令词的补全候选
    Candidates,
    /// Buffer与窗口身份目录
    Buffers,
    /// 外部组件拥有的扩展内容
    Extension,
    /// 真实PTY屏幕；会话归终端组件，视口归Window
    Terminal,
    /// agent独立邮件线程
    Mail,
}
impl BufferKind {
    /// 映射到四种默认业务视图；详情、编辑和扩展内容返回None
    pub fn view(self) -> Option<View> {
        match self {
            Self::Conversation | Self::Agents => Some(View::Agents),
            Self::Tasks => Some(View::Tasks),
            Self::Inbox => Some(View::Inbox),
            Self::Runtime => Some(View::Components),
            _ => None,
        }
    }
}
#[derive(Clone)]
/// 共享业务内容和编辑草稿；窗口宽度、滚动与选择不存入此处
pub struct AppBuffer {
    pub(crate) inspection: Option<crate::tool_inspection::State>,
    pub(crate) scene: Option<crate::components::surface::Content>,
    pub(crate) blocks: Vec<crate::components::document::NativeBlock>,
    pub(crate) keymap_key: Option<String>,
    pub(crate) provider: Option<composition_core::BindingId>,
    /// 原内容提供者当前不可用，最后有效内容仍保留
    pub offline: bool,
    /// 最近投影错误，不改写业务工具终态
    pub error: Option<String>,
    /// 内容投影类别
    pub kind: BufferKind,
    /// 关联agent，None表示共享内容
    pub agent: Option<Id>,
    /// 无块/场景模式下的语义源行
    pub lines: Vec<Line<'static>>,
    pub(crate) items: Vec<ContentItem>,
    /// 页面语义源行，各窗口独立保存页选择
    pub pages: Vec<Vec<Line<'static>>>,
    /// 可编辑内容及焦点操作缓存；None表示只读
    pub pane: Option<Pane>,
    /// 数据筛选文本，不是命令或授权凭据
    pub query: String,
    pub(crate) tool_reference: Option<crate::components::document::ToolRef>,
    /// 本会话内容中显式展开的邮件；随Buffer释放。
    pub(crate) expanded_mail: std::collections::BTreeSet<Id>,
    /// 邮件线程页，0为最新一页。
    pub(crate) mail_page: usize,
}
impl AppBuffer {
    /// 文本读取不依赖窗口宽度，也不包含卡片内边距；完整业务原文仍保存在Journal
    pub fn text(&self) -> String {
        if let Some(scene) = &self.scene {
            return scene.tree.text();
        }
        if let Some(pane) = &self.pane {
            return pane.editor.text.clone();
        }
        if !self.blocks.is_empty() {
            return self
                .blocks
                .iter()
                .flat_map(|block| block.source_lines())
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
        }
        self.lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub(crate) fn extension() -> Self {
        Self::view(BufferKind::Extension, None)
    }
    fn view(kind: BufferKind, agent: Option<Id>) -> Self {
        Self {
            inspection: None,
            blocks: vec![],
            scene: None,
            keymap_key: None,
            provider: None,
            offline: false,
            error: None,
            kind,
            agent,
            lines: vec![],
            items: vec![],
            pages: vec![],
            pane: if kind == BufferKind::Editor {
                Some(Pane::default())
            } else {
                None
            },
            query: String::new(),
            tool_reference: None,
            expanded_mail: Default::default(),
            mail_page: 0,
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) struct AgentBuffers {
    pub conversation: BufferId,
    pub mail: BufferId,
    pub editor: BufferId,
    pub candidates: BufferId,
}

fn framework_error(error: FrameworkError) -> Error {
    Error::InvalidTransition(format!("窗口操作失败：{error}"))
}
impl Ui {
    pub(crate) fn focused_editable(&self) -> bool {
        self.desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
            .and_then(|window| self.desktop.buffer(window.buffer))
            .is_some_and(|buffer| {
                buffer.content.pane.is_some()
                    && buffer
                        .content
                        .agent
                        .is_none_or(|id| self.snapshot.agents.contains_key(&id))
            })
    }
    pub(crate) fn agent_bootstrap(&mut self) -> AgentBuffers {
        self.create_bootstrap_buffers()
    }
    /// 保存旧Buffer视口并恢复新Buffer的窗口局部视图；未知身份转InvalidTransition
    pub fn bind_window(
        &mut self,
        window: WindowId,
        buffer: BufferId,
    ) -> Result<()> {
        self.desktop
            .check_bind(window, buffer)
            .map_err(framework_error)?;
        self.save_cursor();
        self.finish_scroll(window);
        let old = self
            .desktop
            .window(window)
            .ok_or_else(|| framework_error(FrameworkError::UnknownWindow))?
            .clone();
        if old.buffer == buffer {
            return Ok(());
        }
        self.desktop.bind(window, buffer).map_err(framework_error)?;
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
    pub(crate) fn initialize_workspace(&mut self) {
        if self.desktop.tabs().next().is_some() {
            return;
        }
        let header = self.desktop.create_buffer(
            "运行概览",
            AppBuffer::view(BufferKind::Header, None),
        );
        let status = self
            .desktop
            .create_buffer("状态栏", AppBuffer::view(BufferKind::Status, None));
        self.shared_buffers.insert(BufferKind::Header as u8, header);
        self.shared_buffers.insert(BufferKind::Status as u8, status);
        for (kind, title) in [
            (BufferKind::Agents, "AGENTS"),
            (BufferKind::Tasks, "TASKS"),
            (BufferKind::Inbox, "INBOX"),
            (BufferKind::Runtime, "RUNTIME"),
            (BufferKind::Buffers, "BUFFERS"),
        ] {
            let id = self
                .desktop
                .create_buffer(title, AppBuffer::view(kind, None));
            self.shared_buffers.insert(kind as u8, id);
        }
        let agents = self.snapshot.agents.keys().copied().collect::<Vec<_>>();
        for id in agents {
            self.ensure_agent_buffers(id);
        }
        let agent = self.snapshot.agents.keys().next().copied();
        let buffers = if let Some(agent) = agent {
            self.agent_buffers[&agent]
        } else {
            self.create_bootstrap_buffers()
        };
        {
            let tab = self.desktop.create_tab("Workspace");
            let h = self.desktop.add_tiled(tab, header, false).unwrap();
            let f = self.desktop.add_tiled(tab, status, false).unwrap();
            let sidebar = self
                .desktop
                .add_tiled(
                    tab,
                    self.shared_buffers[&(BufferKind::Agents as u8)],
                    true,
                )
                .unwrap();
            let main_buffer = buffers.conversation;
            let main = self.desktop.add_tiled(tab, main_buffer, true).unwrap();
            self.default_view_window = Some(main);
            self.agent_slots
                .insert((main, BufferKind::Conversation), buffers.conversation);
            self.agent_slots
                .insert((main, BufferKind::Mail), buffers.mail);
            if let Some(agent) = agent {
                self.window_agents.insert(main, agent);
            }
            {
                self.desktop
                    .set_buffer_tabs(
                        main,
                        Some(vec![
                            buffers.conversation,
                            self.shared_buffers[&(BufferKind::Tasks as u8)],
                            self.shared_buffers[&(BufferKind::Inbox as u8)],
                            self.shared_buffers[&(BufferKind::Runtime as u8)],
                            buffers.mail,
                        ]),
                    )
                    .unwrap();
            }
            let input =
                self.desktop.add_tiled(tab, buffers.editor, true).unwrap();
            self.default_input_window = Some(input);
            self.agent_slots
                .insert((input, BufferKind::Editor), buffers.editor);
            for window in [h, f, sidebar, main, input] {
                let chrome = window == h || window == f;
                self.desktop
                    .set_window_options(
                        window,
                        WindowOptions {
                            border: false,
                            title: !chrome,
                            separator: !chrome,
                            tab_bar: window != input,
                            backdrop: Backdrop::None,
                        },
                    )
                    .unwrap();
            }
            self.desktop.set_minimum(main, 8, 3).unwrap();
            self.desktop.set_minimum(input, 8, 3).unwrap();
            let middle = Tile::split(
                Axis::Horizontal,
                SplitSize::First(26),
                Tile::Window(sidebar),
                Tile::Window(main),
            );
            let body = Tile::split(
                Axis::Vertical,
                SplitSize::Second(5),
                middle,
                Tile::Window(input),
            );
            let root = Tile::split(
                Axis::Vertical,
                SplitSize::First(1),
                Tile::Window(h),
                Tile::split(
                    Axis::Vertical,
                    SplitSize::Second(2),
                    body,
                    Tile::Window(f),
                ),
            );
            self.desktop.set_layout(tab, root).unwrap();
            self.desktop.focus(input).unwrap();
            tracing::info!(
                event = "tui_workspace_initialized",
                tab = tab.0,
                window = main.0,
                input = input.0,
                buffer_references = 5,
                "初始布局就绪"
            );
        }
        self.sync_focus();
        self.refresh_localized_titles();
    }
    pub(crate) fn refresh_localized_titles(&mut self) {
        for (kind, id) in [
            (BufferKind::Header, "overview-title"),
            (BufferKind::Status, "status-title"),
            (BufferKind::Agents, "agents-title"),
            (BufferKind::Tasks, "tasks-title"),
            (BufferKind::Inbox, "inbox-title"),
            (BufferKind::Runtime, "runtime-title"),
            (BufferKind::Buffers, "buffers-title"),
        ] {
            if let Some(buffer) = self
                .shared_buffers
                .get(&(kind as u8))
                .and_then(|id| self.desktop.buffer_mut(*id))
            {
                buffer.title = self.translation.label(id);
            }
        }
        for (agent, buffers) in &self.agent_buffers {
            for (buffer, id) in [
                (buffers.conversation, "conversation-title"),
                (buffers.mail, "mail-title"),
                (buffers.editor, "input-title"),
                (buffers.candidates, "candidates-title"),
            ] {
                if let Some(buffer) = self.desktop.buffer_mut(buffer) {
                    buffer.title =
                        format!("{} {agent}", self.translation.label(id));
                }
            }
        }
    }
    pub(crate) fn ensure_agent_buffers(&mut self, agent: Id) {
        if self.agent_buffers.get(&agent).is_some_and(|buffers| {
            [
                buffers.conversation,
                buffers.mail,
                buffers.editor,
                buffers.candidates,
            ]
            .iter()
            .all(|id| self.desktop.buffer(*id).is_some())
        }) {
            return;
        }
        let previous = self.agent_buffers.get(&agent).copied();
        let conversation = previous
            .map(|b| b.conversation)
            .filter(|id| self.desktop.buffer(*id).is_some())
            .unwrap_or_else(|| {
                self.desktop.create_buffer(
                    format!(
                        "{} {agent}",
                        self.translation.label("conversation-title")
                    ),
                    AppBuffer::view(BufferKind::Conversation, Some(agent)),
                )
            });
        let mail = previous
            .map(|b| b.mail)
            .filter(|id| self.desktop.buffer(*id).is_some())
            .unwrap_or_else(|| {
                self.desktop.create_buffer(
                    format!("{} {agent}", self.translation.label("mail-title")),
                    AppBuffer::view(BufferKind::Mail, Some(agent)),
                )
            });
        let editor = previous
            .map(|b| b.editor)
            .filter(|id| self.desktop.buffer(*id).is_some())
            .unwrap_or_else(|| {
                self.desktop.create_buffer(
                    format!(
                        "{} {agent}",
                        self.translation.label("input-title")
                    ),
                    AppBuffer::view(BufferKind::Editor, Some(agent)),
                )
            });
        self.desktop
            .buffer_mut(editor)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap()
            .completion
            .catalogue = self.commands.clone();
        let candidates = previous
            .map(|b| b.candidates)
            .filter(|id| self.desktop.buffer(*id).is_some())
            .unwrap_or_else(|| {
                self.desktop.create_buffer(
                    format!(
                        "{} {agent}",
                        self.translation.label("candidates-title")
                    ),
                    AppBuffer::view(BufferKind::Candidates, Some(agent)),
                )
            });
        self.agent_buffers.insert(
            agent,
            AgentBuffers {
                conversation,
                mail,
                editor,
                candidates,
            },
        );
    }
    pub(crate) fn ensure_shared_buffer(
        &mut self,
        kind: BufferKind,
    ) -> BufferId {
        if let Some(id) = self
            .shared_buffers
            .get(&(kind as u8))
            .copied()
            .filter(|id| self.desktop.buffer(*id).is_some())
        {
            return id;
        }
        let id = self
            .desktop
            .create_buffer(format!("{kind:?}"), AppBuffer::view(kind, None));
        self.shared_buffers.insert(kind as u8, id);
        self.refresh_localized_titles();
        id
    }
    /// 当前焦点内容类别；无有效焦点或绑定时返回None
    pub fn focused_kind(&self) -> Option<BufferKind> {
        let w = self.desktop.window(self.desktop.focused()?)?;
        Some(self.desktop.buffer(w.buffer)?.content.kind)
    }
    /// 优先使用焦点内容或该Window的agent上下文，最后回退目录选择。
    pub fn focused_agent(&self) -> Option<Id> {
        if self.group_page().is_some() {
            return None;
        }
        self.desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
            .and_then(|w| self.desktop.buffer(w.buffer))
            .and_then(|b| b.content.agent)
            .filter(|id| self.snapshot.agents.contains_key(id))
            .or_else(|| {
                self.desktop
                    .focused()
                    .and_then(|window| self.window_agents.get(&window).copied())
                    .filter(|id| self.snapshot.agents.contains_key(id))
            })
            .or_else(|| {
                self.snapshot
                    .agents
                    .keys()
                    .nth(self.selected_agent)
                    .copied()
            })
    }
    /// 取得焦点编辑内容，否则创建/取得所选agent的输入缓存
    ///
    /// 调用者须先验证focused_editable，避免把只读窗口输入写入隐藏草稿
    pub fn pane(&mut self) -> &mut Pane {
        if let Some(buffer) = self
            .desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
            .map(|window| window.buffer)
            && self
                .desktop
                .buffer(buffer)
                .is_some_and(|buffer| buffer.content.pane.is_some())
        {
            return self
                .desktop
                .buffer_mut(buffer)
                .unwrap()
                .content
                .pane
                .as_mut()
                .unwrap();
        }
        let id = self
            .current_agent_buffers()
            .expect("编辑内容需要真实Agent或启动草稿")
            .editor;
        self.desktop
            .buffer_mut(id)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap()
    }
    /// 只读取得焦点编辑内容或所选agent的已有输入缓存，不创建Buffer
    pub fn pane_ref(&self) -> Option<&Pane> {
        if let Some(pane) = self
            .desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
            .and_then(|window| self.desktop.buffer(window.buffer))
            .and_then(|buffer| buffer.content.pane.as_ref())
        {
            return Some(pane);
        }
        let id = self
            .focused_agent()
            .and_then(|agent| self.agent_buffers.get(&agent).copied())
            .or(self.bootstrap_buffers)?
            .editor;
        self.desktop.buffer(id)?.content.pane.as_ref()
    }
    /// 读取agent未读数；尚无输入Buffer时返回零
    pub fn unread(&self, agent: Id) -> usize {
        self.agent_buffers
            .get(&agent)
            .and_then(|b| self.desktop.buffer(b.editor))
            .and_then(|b| b.content.pane.as_ref())
            .map(|p| p.unread)
            .unwrap_or(0)
    }
    pub(crate) fn increment_unread(&mut self, agent: Id) {
        self.ensure_agent_buffers(agent);
        self.desktop
            .buffer_mut(self.agent_buffers[&agent].editor)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap()
            .unread += 1;
    }
    /// 克隆当前焦点独立视口；无焦点时返回默认跟随视口
    pub fn viewport(&self) -> Viewport {
        self.desktop
            .focused()
            .and_then(|w| self.desktop.window(w))
            .map(|w| w.viewport.clone())
            .unwrap_or_default()
    }
    /// 按屏幕行滚动焦点窗口，负数向上；使用最近展示边界同步夹紧
    pub fn scroll_focused(&mut self, delta: i32) {
        if let Some(id) = self.desktop.focused() {
            self.scroll_window(id, delta);
        }
    }
    pub(crate) fn scroll_window(&mut self, id: WindowId, delta: i32) {
        if crate::components::history_pages::scroll(self, id, delta) {
            return;
        }
        if scene::scroll(self, id, None, delta) {
            return;
        }
        self.finish_scroll(id);
        let limit = crate::render::scroll_limit(self, id).unwrap_or(u16::MAX);
        self.scroll_window_by(id, delta, limit);
    }
    fn scroll_window_by(&mut self, id: WindowId, delta: i32, limit: u16) {
        let conversation = self
            .desktop
            .window(id)
            .and_then(|window| self.desktop.buffer(window.buffer))
            .is_some_and(|buffer| {
                buffer.content.kind == BufferKind::Conversation
            });
        let Ok(view) = self.desktop.viewport_mut(id) else {
            return;
        };
        let next = (i64::from(view.scroll) + i64::from(delta))
            .clamp(0, i64::from(limit)) as u16;
        // 取消页动画后，follow必须依据当前视口重算；零位移也要撤销旧尾部意图。
        view.follow = conversation && next == limit;
        if next == view.scroll {
            return;
        }
        view.scroll = next;
    }
}

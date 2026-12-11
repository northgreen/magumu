//! 业务Snapshot的UI副本与本地调度状态；权威业务提交仍属于agent协调器
//!
//! Desktop拥有Buffer与视口。排版/正文缓存只保存派生结果，异步工作须携带
//! generation并在提交时复核；Ui不跨await或计算池传递RefCell借用
use crate::command_syntax::Token;
use crate::editor::Editor;
use magumu_session_api::*;
use std::collections::BTreeMap;

#[path = "sidebar.rs"]
pub(crate) mod sidebar;
#[path = "task_controls.rs"]
mod task_controls;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// 四种默认业务视图，不等同于框架中可自由创建的Tab
pub enum View {
    /// agent会话
    Agents,
    /// 任务目录
    Tasks,
    /// 授权和提问收件箱
    Inbox,
    /// 运行时组件状态
    Components,
}
#[derive(Clone, Default)]
/// 共享编辑内容；编辑器cursor是焦点窗口的操作缓存，持久光标在Window.viewport
pub struct Pane {
    pub(crate) undo: crate::vim::undo::Undo,
    pub(crate) vim_register: crate::vim::Register,
    /// 同Buffer各窗口共享的附件草稿；提交才转移到任务，Esc/失焦保留
    pub attachments: Vec<magumu_session_api::ImageRef>,
    pub(crate) attachment_cancel: tokio_util::sync::CancellationToken,
    /// 草稿和提交历史；切焦点前后保存/恢复独立光标
    pub editor: Editor,
    /// 当前内容未读计数
    pub unread: usize,
    pub(crate) completion: crate::commands::Completion,
}
impl Pane {
    /// 取消在途剪贴板读取，已加入草稿的图片保持不变
    pub(crate) fn cancel_attachment_read(&mut self) {
        self.attachment_cancel.cancel();
        self.attachment_cancel = tokio_util::sync::CancellationToken::new();
    }
}
/// 单写者界面状态，业务副本、用户布局和派生缓存不互相充当权威
pub struct Ui {
    pub(crate) sidebar: sidebar::Sidebar,
    pub(crate) groups: crate::groups::Groups,
    /// 四业务视图固定绑定的初始会话窗口；销毁后保留失效身份。
    pub(crate) default_view_window: Option<crate::framework::WindowId>,
    /// 初始输入窗口，普通会话聚焦输入时复用其导航位置。
    pub(crate) default_input_window: Option<crate::framework::WindowId>,
    /// 各全局Window最近绑定的agent；共享业务内容沿用窗口自身上下文。
    pub(crate) window_agents: BTreeMap<crate::framework::WindowId, Id>,
    /// 普通Agent导航所替换的内容身份，按窗口及用途记录。
    pub(crate) agent_slots: BTreeMap<
        (crate::framework::WindowId, crate::workspace::BufferKind),
        crate::framework::BufferId,
    >,
    pub(crate) notifications: crate::notifications::Notifications,
    pub(crate) embedded_terminal: crate::embedded_terminal::View,
    pub(crate) viewport_changes: tokio::sync::watch::Sender<u64>,
    pub(crate) vcs_status: crate::components::vcs_status::Cache,
    pub(crate) stop_press: Option<(Id, std::time::Instant)>,
    pub(crate) localization: Option<crate::localization::Localization>,
    pub(crate) locale_revision: u64,
    pub(crate) translation: crate::localization::View,
    pub(crate) editor_settings: crate::external_editor::Settings,
    pub(crate) editor_request: Option<crate::external_editor::Request>,
    pub(crate) editor_failure: Option<crate::external_editor::Failure>,
    pub(crate) which_key: crate::which_key::Hint,
    pub(crate) keymap_browser: crate::keymap_browser::Browser,
    pub(crate) vim_views: BTreeMap<
        (crate::framework::WindowId, crate::framework::BufferId),
        crate::vim::State,
    >,
    pub(crate) scene_views: BTreeMap<
        (crate::framework::WindowId, crate::framework::BufferId),
        crate::workspace::scene::View,
    >,
    pub(crate) scene_failures:
        BTreeMap<crate::framework::WindowId, crate::render::scene_jobs::Key>,
    pub(crate) appearance: Option<crate::components::appearance::Appearance>,
    pub(crate) scene_frames:
        BTreeMap<crate::framework::WindowId, crate::render::scene_jobs::Cached>,
    pub(crate) pending_actions:
        std::collections::VecDeque<crate::components::desktop::InputReply>,
    pub(crate) action_generation: u64,
    pub(crate) unavailable_actions: BTreeMap<String, String>,
    pub(crate) keymap_directory:
        std::rc::Rc<std::cell::RefCell<crate::keymap::registry::Directory>>,
    pub(crate) native_editor: Option<composition_core::BindingId>,
    pub(crate) external_editor: bool,
    pub(crate) image_settings: crate::configuration::ImageSettings,
    pub(crate) image_store: Option<magumu_session_api::AttachmentStore>,
    pub(crate) action_directory: crate::components::action_registry::Directory,
    pub(crate) keymaps: crate::keymap::Keymaps,
    pub(crate) input_state: crate::keymap::InputState,
    pub(crate) document_frames:
        BTreeMap<crate::framework::WindowId, crate::render::DocumentFrame>,
    pub(crate) document_failures:
        BTreeMap<(crate::framework::BufferId, u16, usize), u64>,
    /// 排版池繁忙时由心跳安排下一轮准备；新一轮完整准备开始时清零。
    pub(crate) layout_retry_pending: bool,
    /// 正文排版持续繁忙期间只记录首次状态通知。
    pub(crate) document_compute_busy: bool,
    /// 显示树排版持续繁忙期间只记录首次状态通知。
    pub(crate) scene_compute_busy: bool,
    pub(crate) commands_dirty: bool,
    pub(crate) content_generation: u64,
    pub(crate) content_resume: Option<crate::framework::BufferId>,
    pub(crate) diagram_source_detail: bool,
    pub(crate) diagram_provider: Option<composition_core::BindingId>,
    pub(crate) diagram_preparation: crate::diagram::Generation,
    pub(crate) diagram_cache_owner: u64,
    pub(crate) history_lines: std::cell::RefCell<
        BTreeMap<magumu_session_api::Id, crate::render::content::HistoryLines>,
    >,
    pub(crate) native_documents:
        BTreeMap<u64, crate::components::content::NativeSlot>,
    pub(crate) prepared_snapshots:
        crate::components::desktop::PreparedSnapshots,
    pub(crate) projection_cache: BTreeMap<
        crate::framework::BufferId,
        (u64, composition_core::BindingId, String),
    >,
    pub(crate) wrap_cache: std::cell::RefCell<
        BTreeMap<
            (crate::framework::BufferId, u16, usize),
            std::sync::Arc<crate::render::wrapped::WrappedLines>,
        >,
    >,
    pub(crate) scroll_bounds: BTreeMap<
        crate::framework::WindowId,
        (crate::framework::BufferId, u16, usize, u16),
    >,
    pub(crate) block_layouts: std::cell::RefCell<
        BTreeMap<
            (crate::framework::BufferId, u16),
            std::sync::Arc<crate::render::blocks::BlockLayout>,
        >,
    >,
    pub(crate) completion_owner: Option<composition_core::BindingId>,
    pub(crate) native_completion: Option<composition_core::BindingId>,
    pub(crate) completion_refresh: crate::components::completion::Refresh,
    pub(crate) commands: Vec<crate::commands::SlashCommand>,
    /// 最近同步的业务权威副本，布局操作不创建业务Run
    pub snapshot: Snapshot,
    pub(crate) tool_presenters: crate::components::tool_presenters::Directory,
    pub(crate) tool_views:
        BTreeMap<(Id, String), crate::components::tool_presenters::View>,
    pub(crate) tool_details:
        BTreeMap<(Id, String), crate::components::tool_presenters::View>,
    pub(crate) selected_tools: BTreeMap<
        crate::framework::WindowId,
        crate::components::document::ToolRef,
    >,
    pub(crate) tool_cards: std::cell::RefCell<
        BTreeMap<
            crate::components::document::ToolRef,
            crate::components::document::NativeBlock,
        >,
    >,
    /// agent目录中的零起点选择索引
    pub selected_agent: usize,
    /// 任务目录中的零起点选择索引
    pub selected_task: usize,
    /// 交互目录中的零起点选择索引
    pub selected_interaction: usize,
    /// 当前默认业务视图
    pub view: View,
    /// 共享内容、窗口独立视口和Tab拓扑的唯一权威
    pub desktop: crate::framework::Desktop<crate::workspace::AppBuffer>,
    pub(crate) agent_buffers: BTreeMap<Id, crate::workspace::AgentBuffers>,
    pub(crate) bootstrap_buffers: Option<crate::workspace::AgentBuffers>,
    pub(crate) shared_buffers: BTreeMap<u8, crate::framework::BufferId>,
    pub(crate) candidate_window: Option<crate::framework::WindowId>,
    pub(crate) last_area: ratatui::layout::Rect,
    pub(crate) saved_views: BTreeMap<
        (crate::framework::WindowId, crate::framework::BufferId),
        crate::framework::Viewport,
    >,
    pub(crate) scroll_motions: crate::workspace::motion::Motions,
    pub(crate) feedback_clock: crate::feedback::Clock,
    pub(crate) completion_views: BTreeMap<
        (crate::framework::WindowId, crate::framework::BufferId),
        crate::commands::Completion,
    >,
    /// 状态提示，不代表命令已提交成功
    pub message: String,
    /// 宿主冻结的项目来源信任状态，持续显示在顶栏。
    pub(crate) project_trust: String,
    pub(crate) project_review: Option<crate::project_trust::PendingReview>,
    /// UI退出请求标记
    pub quitting: bool,
    /// 宿主是否启用自动任务分配
    pub auto_assign: bool,
    /// 可信宿主冻结的普通创建默认角色；恢复快照保持各 agent 的原角色。
    pub(crate) default_role: Option<String>,
    /// 上游冻结用量的显示快照；None明确表示未知，UI不自行估算。
    pub context_status: Option<crate::ContextStatus>,
}
impl Ui {
    pub(crate) fn sync_localization(&mut self) -> Result<()> {
        let Some(localization) = &self.localization else {
            return Ok(());
        };
        let (revision, view) = localization
            .view()
            .map_err(|error| Error::Protocol(error.to_string()))?;
        if self.locale_revision != revision {
            self.translation = view;
            self.locale_revision = revision;
            self.content_generation = self.content_generation.wrapping_add(1);
            // 原始历史、工具正文和提示词与界面语言无关；延续成功投影身份，
            // 只使含可翻译标签的列表和chrome失效，保留Markdown与几何缓存。
            let previous = self.content_generation.wrapping_sub(1);
            self.projection_cache.retain(|buffer, stamp| {
                let stable =
                    self.desktop.buffer(*buffer).is_some_and(|buffer| {
                        matches!(
                            buffer.content.kind,
                            crate::BufferKind::Conversation
                                | crate::BufferKind::Tools
                                | crate::BufferKind::Diff
                                | crate::BufferKind::Summary
                                | crate::BufferKind::Prompt
                        )
                    });
                if stable && stamp.0 == previous {
                    stamp.0 = self.content_generation;
                    true
                } else {
                    false
                }
            });
            self.refresh_localized_titles();
            self.refresh_keymap_browser();
        }
        Ok(())
    }

    pub(crate) fn reconcile_input(&mut self) {
        let Some(window) = self
            .desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
            .cloned()
        else {
            self.input_state.cancel();
            return;
        };
        let transient = if window.output_selection.mode
            != crate::framework::OutputMode::Browse
        {
            Some("output_visual".into())
        } else if self.focused_kind() == Some(crate::BufferKind::Editor) {
            let pane = self.pane();
            (!pane.completion.candidates(&pane.editor).is_empty())
                .then(|| "candidates".into())
        } else {
            None
        };
        let ctx = crate::keymap::Context {
            editable: self.focused_editable(),
            has_agent: self.agent().is_some(),
            window: window.id.0,
            buffer: window.buffer.0,
            tab: self.desktop.active_tab().expect("焦点属于活动Tab").0,
            key: self
                .desktop
                .buffer(window.buffer)
                .map(|buffer| {
                    buffer.content.keymap_key.clone().unwrap_or_else(|| {
                        crate::components::content::buffer_key(
                            buffer.content.kind,
                            buffer.content.agent,
                        )
                    })
                })
                .unwrap_or_default(),
            mode: self.active_mode(),
            transient,
            modal: self.desktop.modal().is_some(),
        };
        self.keymaps.reconcile(&mut self.input_state, ctx);
        self.input_state.modes.retain(|(window, buffer), _| {
            self.desktop
                .window(crate::framework::WindowId(*window))
                .is_some()
                && self
                    .desktop
                    .buffer(crate::framework::BufferId(*buffer))
                    .is_some()
        });
    }
    pub(crate) fn sync_actions(&mut self) {
        let generation = self
            .action_directory
            .generation
            .get()
            .wrapping_add(self.action_directory.entries.revision());
        if generation == self.action_generation {
            return;
        }
        self.action_generation = generation;
        self.unavailable_actions.clear();
        let native = crate::actions::descriptors();
        let entries = self.action_directory.entries.borrow();
        for binding in self
            .keymaps
            .config
            .global
            .iter()
            .chain(
                self.keymaps
                    .config
                    .modes
                    .values()
                    .flat_map(|mode| &mode.bindings),
            )
            .chain(
                self.keymaps
                    .config
                    .buffers
                    .iter()
                    .flat_map(|rule| &rule.bindings),
            )
            .chain(
                self.keymaps
                    .config
                    .hydras
                    .values()
                    .flat_map(|hydra| &hydra.heads),
            )
        {
            let Some(id) = &binding.action else { continue };
            if native.iter().any(|native| &native.id == id)
                || id.starts_with("command:")
            {
                continue;
            }
            let reason = match entries.get(id) {
                None => Some("动作提供者离线".to_string()),
                Some(entry) if entry.descriptor.version != binding.version => {
                    Some("动作公开版本不匹配".to_string())
                }
                Some(entry) => composition_compat::ComponentValue::into_value(
                    crate::components::data_tree::DataTree(
                        binding.args.clone(),
                    ),
                )
                .and_then(|args| {
                    entry
                        .descriptor
                        .argument_contract()
                        .check_arguments("args", &[args])
                })
                .err()
                .map(|error| error.to_string()),
            };
            if let Some(reason) = reason {
                let reference = if binding.version > 1 {
                    format!("{id}@{}", binding.version)
                } else {
                    id.clone()
                };
                self.unavailable_actions
                    .insert(reference, format!("{id}不可用：{reason}"));
            }
        }
        drop(entries);
        self.input_state.cancel();
    }
    fn keymap_help(&mut self, text: String) -> Result<()> {
        self.help_document(250, "KEYMAP", text)
    }
    pub(crate) fn approval_help(&mut self, text: String) -> Result<()> {
        self.help_document(251, "APPROVAL", text)
    }
    pub(crate) fn context_inspection_help(
        &mut self,
        lines: Vec<crate::scene::text::Line<'static>>,
    ) -> Result<()> {
        self.help_lines(252, "INSPECT CONTEXT", lines)?;
        if let Some(window) = self.desktop.focused() {
            let viewport =
                self.desktop.viewport_mut(window).map_err(|error| {
                    Error::InvalidTransition(format!("窗口操作失败：{error}"))
                })?;
            // 检视是自上而下的有界文档，不继承对话窗口的自动跟尾策略。
            viewport.follow = false;
            viewport.scroll = 0;
            viewport.horizontal = 0;
        }
        Ok(())
    }
    fn help_document(
        &mut self,
        key: u8,
        title: &str,
        text: String,
    ) -> Result<()> {
        let lines = text
            .lines()
            .map(|line| crate::scene::text::Line::from(line.to_owned()))
            .collect();
        self.help_lines(key, title, lines)
    }
    pub(crate) fn help_lines(
        &mut self,
        key: u8,
        title: &str,
        lines: Vec<crate::scene::text::Line<'static>>,
    ) -> Result<()> {
        use crate::framework::FloatPlacement;
        let buffer = if let Some(id) = self
            .shared_buffers
            .get(&key)
            .copied()
            .filter(|id| self.desktop.buffer(*id).is_some())
        {
            id
        } else {
            let id = self
                .desktop
                .create_buffer(title, crate::AppBuffer::extension());
            self.shared_buffers.insert(key, id);
            id
        };
        self.desktop
            .update_buffer(buffer, |content| {
                content.lines = lines;
            })
            .map_err(|error| {
                Error::InvalidTransition(format!("窗口操作失败：{error}"))
            })?;
        let tab = self
            .desktop
            .active_tab()
            .ok_or_else(|| Error::InvalidTransition("没有活动Tab".into()))?;
        let window = self
            .desktop
            .open_float(tab, buffer, FloatPlacement::default(), true)
            .map_err(|error| {
                Error::InvalidTransition(format!("窗口操作失败：{error}"))
            })?;
        self.desktop
            .set_window_options(
                window,
                crate::framework::WindowOptions {
                    backdrop: crate::framework::Backdrop::Dim,
                    ..Default::default()
                },
            )
            .map_err(|error| {
                Error::InvalidTransition(format!("窗口操作失败：{error}"))
            })?;
        self.desktop.focus(window).map_err(|error| {
            Error::InvalidTransition(format!("窗口操作失败：{error}"))
        })?;
        Ok(())
    }
    /// 按焦点Buffer类别和视图模式覆盖返回主模式，无焦点时browse
    pub fn active_mode(&self) -> String {
        let Some(window) = self
            .desktop
            .focused()
            .and_then(|id| self.desktop.window(id))
        else {
            return "browse".into();
        };
        let Some(buffer) = self.desktop.buffer(window.buffer) else {
            return "browse".into();
        };
        let default = self.group_mode().unwrap_or(match buffer.content.kind {
            _ if buffer.content.inspection.is_some() => "buffers",
            crate::BufferKind::Editor => "edit",
            crate::BufferKind::Tasks => "tasks",
            crate::BufferKind::Inbox => "inbox",
            crate::BufferKind::Palette => "palette",
            crate::BufferKind::Buffers => "buffers",
            _ if buffer.content.pane.is_some() => "edit",
            _ => "browse",
        });
        let ctx = crate::keymap::Context {
            editable: self.focused_editable(),
            has_agent: self.agent().is_some(),
            window: window.id.0,
            buffer: window.buffer.0,
            tab: self.desktop.active_tab().map_or(0, |id| id.0),
            key: buffer.content.keymap_key.clone().unwrap_or_else(|| {
                crate::components::content::buffer_key(
                    buffer.content.kind,
                    buffer.content.agent,
                )
            }),
            mode: default.into(),
            transient: None,
            modal: self.desktop.modal().is_some(),
        };
        self.keymaps.mode(&self.input_state, &ctx)
    }
    /// 合并默认规则、校验并编译后原子发布；失败保留原键位，错误为Configuration
    pub fn configure_keymap(
        &mut self,
        mut config: crate::keymap::Config,
    ) -> Result<()> {
        config.tag("user");
        config.normalize_contribution()?;
        if config.version != 1 {
            return Err(Error::Configuration("keymap.version必须为1".into()));
        }
        let mut merged = crate::keymap::defaults();
        let sources = [merged.clone(), config.clone()];
        merged.overlay(config);
        let mut compiled = crate::keymap::Keymaps::compile(merged.clone())?;
        compiled.record_sources(&sources);
        let native = crate::actions::descriptors();
        for binding in merged
            .global
            .iter()
            .chain(merged.modes.values().flat_map(|mode| &mode.bindings))
            .chain(merged.buffers.iter().flat_map(|rule| &rule.bindings))
            .chain(merged.hydras.values().flat_map(|hydra| &hydra.heads))
        {
            if let Some(action) = &binding.action {
                if native.iter().any(|entry| &entry.id == action) {
                    crate::actions::validate(action, &binding.args).map_err(
                        |error| Error::Configuration(error.to_string()),
                    )?;
                } else if let Some(entry) =
                    self.action_directory.entries.borrow().get(action)
                {
                    entry
                        .descriptor
                        .argument_contract()
                        .check_arguments(
                            "args",
                            &[composition_compat::ComponentValue::into_value(
                                crate::components::data_tree::DataTree(
                                    binding.args.clone(),
                                ),
                            )
                            .map_err(|error| {
                                Error::Configuration(error.to_string())
                            })?],
                        )
                        .map_err(|error| {
                            Error::Configuration(error.to_string())
                        })?;
                }
            }
            if let Some(action) = &binding.action
                && !native.iter().any(|entry| {
                    &entry.id == action && entry.version == binding.version
                })
                && self
                    .action_directory
                    .entries
                    .borrow()
                    .get(action)
                    .is_none_or(|entry| {
                        entry.descriptor.version != binding.version
                    })
                && !action.strip_prefix("command:").is_some_and(|name| {
                    self.commands.iter().any(|spec| spec.name == name)
                })
            {
                return Err(Error::Configuration(format!(
                    "未知Action：{action}"
                )));
            }
        }
        for action in ["ui.quit", "ui.cancel"] {
            if !merged.global.iter().any(|binding| {
                binding.keys.len() == 1
                    && binding.action.as_deref() == Some(action)
            }) {
                return Err(Error::Configuration(format!(
                    "必须保留{action}入口"
                )));
            }
        }
        let mut candidate = self.keymap_directory.borrow().clone();
        candidate.user = merged;
        self.keymaps = candidate.compile(&self.commands)?;
        self.vim_views.clear();
        *self.keymap_directory.borrow_mut() = candidate;
        let _ = compiled;
        self.action_generation = u64::MAX;
        self.sync_actions();
        let scroll = self.keymaps.config.scroll.unwrap_or_default();
        if !scroll.enabled || scroll.reduced_motion {
            self.finish_all_scroll();
        }
        Ok(())
    }
    /// 从业务快照构建默认工作区，不发模型请求或读取用户配置
    pub fn new(snapshot: Snapshot) -> Self {
        let mut ui = Self::empty(snapshot);
        ui.commands = crate::commands::builtins();
        ui.initialize_workspace();
        ui.sidebar_refresh();
        ui
    }
    pub(crate) fn empty(snapshot: Snapshot) -> Self {
        let message = if !snapshot.agents.is_empty()
            && snapshot
                .agents
                .values()
                .all(|agent| agent.model.is_empty() && agent.backend.is_none())
        {
            magumu_session_api::model_selection::CONFIGURATION_GUIDE.into()
        } else {
            concat!(
                "/help for commands · Alt+1 Agents · Alt+2 Tasks · ",
                "Alt+3 Inbox · Alt+4 Runtime",
            )
            .into()
        };
        Self {
            viewport_changes: tokio::sync::watch::channel(0).0,
            groups: Default::default(),
            sidebar: Default::default(),
            notifications: Default::default(),
            stop_press: None,
            localization: None,
            locale_revision: 1,
            translation: Default::default(),
            pending_actions: Default::default(),
            which_key: Default::default(),
            editor_settings: Default::default(),
            editor_request: None,
            editor_failure: None,
            keymap_browser: Default::default(),
            scroll_motions: Default::default(),
            feedback_clock: Default::default(),
            vim_views: Default::default(),
            appearance: None,
            scene_frames: BTreeMap::new(),
            scene_views: BTreeMap::new(),
            scene_failures: BTreeMap::new(),
            action_generation: 0,
            unavailable_actions: BTreeMap::new(),
            keymap_directory: Default::default(),
            native_editor: None,
            external_editor: false,
            image_settings: Default::default(),
            image_store: None,
            action_directory: Default::default(),
            keymaps: crate::keymap::Keymaps::compile(crate::keymap::defaults())
                .expect("内置Keymap有效"),
            input_state: Default::default(),
            document_frames: BTreeMap::new(),
            document_failures: BTreeMap::new(),
            layout_retry_pending: false,
            document_compute_busy: false,
            scene_compute_busy: false,
            commands_dirty: true,
            content_generation: 0,
            content_resume: None,
            diagram_source_detail: false,
            diagram_provider: None,
            diagram_preparation: Default::default(),
            diagram_cache_owner: crate::render::markdown::new_owner(),
            history_lines: Default::default(),
            native_documents: BTreeMap::new(),
            prepared_snapshots: Default::default(),
            projection_cache: BTreeMap::new(),
            wrap_cache: Default::default(),
            scroll_bounds: Default::default(),
            tool_presenters: Default::default(),
            tool_views: Default::default(),
            tool_details: Default::default(),
            selected_tools: Default::default(),
            tool_cards: Default::default(),
            block_layouts: Default::default(),
            completion_owner: None,
            native_completion: None,
            completion_refresh: Default::default(),
            commands: vec![],
            snapshot,
            selected_agent: 0,
            selected_task: 0,
            selected_interaction: 0,
            view: View::Agents,
            desktop: Default::default(),
            agent_buffers: BTreeMap::new(),
            bootstrap_buffers: None,
            shared_buffers: BTreeMap::new(),
            candidate_window: None,
            last_area: Default::default(),
            saved_views: BTreeMap::new(),
            default_view_window: None,
            default_input_window: None,
            window_agents: BTreeMap::new(),
            agent_slots: BTreeMap::new(),
            completion_views: BTreeMap::new(),
            message,
            quitting: false,
            default_role: None,
            auto_assign: false,
            context_status: None,
            project_trust: String::new(),
            project_review: None,
            vcs_status: crate::components::vcs_status::Cache::default(),
            embedded_terminal: Default::default(),
        }
    }
    pub(crate) fn set_commands(
        &mut self,
        commands: Vec<crate::commands::SlashCommand>,
    ) {
        if self.commands == commands {
            return;
        }
        self.commands = commands;
        *self.action_directory.commands.borrow_mut() = self.commands.clone();
        self.compile_keymaps();
        let ids = self
            .desktop
            .buffers()
            .filter(|buffer| buffer.content.pane.is_some())
            .map(|buffer| buffer.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.desktop
                .buffer_mut(id)
                .unwrap()
                .content
                .pane
                .as_mut()
                .unwrap()
                .completion
                .catalogue = self.commands.clone();
        }
    }
    pub(crate) fn compile_keymaps(&mut self) {
        let compiled =
            self.keymap_directory.borrow_mut().compile(&self.commands);
        if let Ok(compiled) = compiled {
            self.keymaps = compiled;
            self.action_generation = u64::MAX;
            self.sync_actions();
            self.input_state.cancel();
        }
    }
    /// 按当前选择索引读取agent；空目录或越界返回None
    pub fn agent(&self) -> Option<&Agent> {
        self.focused_agent()
            .and_then(|id| self.snapshot.agents.get(&id))
    }
    /// 按当前选择索引读取任务；空目录或越界返回None
    pub fn task(&self) -> Option<&Task> {
        self.snapshot.tasks.values().nth(self.selected_task)
    }
    /// 读取当前可展示交互；不存在返回None
    pub fn interaction(&self) -> Option<&Interaction> {
        self.snapshot
            .interactions
            .values()
            .filter(|i| !i.expired && i.answer.is_none())
            .nth(self.selected_interaction)
    }
    /// 应用完整权威快照并失效派生投影；同sequence仍允许正文被权威替换
    pub fn update(&mut self, snapshot: Snapshot) {
        drop(self.replace_snapshot(snapshot));
    }

    /// 提交新快照并交还旧数据，受管异步入口在计算线程完成旧数据释放。
    pub(crate) fn replace_snapshot(&mut self, snapshot: Snapshot) -> Snapshot {
        // Task value changes preserve the ordered ID list. Only membership
        // changes need selection remapping, with one index shared by windows.
        let task_ids = (!self.snapshot.tasks.keys().eq(snapshot.tasks.keys()))
            .then(|| self.snapshot.tasks.keys().copied().collect::<Vec<_>>());
        let selected_task = task_ids
            .as_ref()
            .and_then(|ids| ids.get(self.selected_task).copied());
        let task_windows = task_ids
            .as_ref()
            .map(|ids| {
                self.desktop
                    .windows()
                    .filter_map(|window| {
                        let buffer = self.desktop.buffer(window.buffer)?;
                        (buffer.content.kind == crate::BufferKind::Tasks).then(
                            || {
                                let id =
                                    ids.get(window.viewport.selection).copied();
                                (window.id, id)
                            },
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.notifications.snapshot(&self.snapshot, &snapshot);
        self.refresh_messages_buffer();
        crate::render::content::reconcile_history(self, &snapshot);
        self.content_generation = self.content_generation.wrapping_add(1);
        let focused = self.agent().map(|a| a.id);
        // 资源事件按权威修订送入通知，长工具期间独立展示风险变化。
        for (run, status) in &snapshot.resources {
            let previous = self.snapshot.resources.get(run);
            let changed = previous.is_none_or(|old| {
                old.alerted != status.alerted || old.revision != status.revision
            });
            if changed
                && (status.alerted || previous.is_some_and(|old| old.alerted))
            {
                self.notify(
                    if status.alerted {
                        crate::notifications::Level::Warning
                    } else {
                        crate::notifications::Level::Info
                    },
                    format!(
                        "资源观测 Run {run} 修订 {}：{}",
                        status.revision,
                        if status.alerted {
                            "达到阈值，请清理或请求扩容"
                        } else {
                            "告警解除"
                        }
                    ),
                );
            }
        }
        let mut unread = Vec::new();
        for (id, run) in &snapshot.runs {
            let previous = self.snapshot.runs.get(id);
            if Some(run.agent) != focused
                && previous.is_none_or(|old| old.text != run.text)
            {
                unread.push(run.agent);
            }
        }
        let retired = std::mem::replace(&mut self.snapshot, snapshot);
        // 已移除Agent的后台阅读缓存随内容所有者释放；存续窗口仍持有正文。
        for (agent, buffers) in &self.agent_buffers {
            if !self.snapshot.agents.contains_key(agent) {
                for buffer in [
                    buffers.conversation,
                    buffers.mail,
                    buffers.editor,
                    buffers.candidates,
                ] {
                    self.desktop.release_cached_buffer_views(buffer);
                }
            }
        }
        self.sidebar_refresh();
        if retired.collaboration != self.snapshot.collaboration {
            self.refresh_groups();
        }
        if task_ids.is_some() {
            let positions = self
                .snapshot
                .tasks
                .keys()
                .enumerate()
                .map(|(index, id)| (*id, index))
                .collect::<BTreeMap<_, _>>();
            if let Some(index) = selected_task.and_then(|id| positions.get(&id))
            {
                self.selected_task = *index;
            }
            for (window, task) in task_windows {
                if let Some(index) = task.and_then(|id| positions.get(&id))
                    && let Ok(view) = self.desktop.viewport_mut(window)
                {
                    view.selection = *index;
                }
            }
        }
        self.context_status = None;
        self.bind_bootstrap_buffers();
        let agents = self.snapshot.agents.keys().copied().collect::<Vec<_>>();
        for agent in agents {
            self.ensure_agent_buffers(agent);
        }
        for agent in unread {
            self.increment_unread(agent);
        }
        self.selected_agent = self
            .selected_agent
            .min(self.snapshot.agents.len().saturating_sub(1));
        self.selected_task = self
            .selected_task
            .min(self.snapshot.tasks.len().saturating_sub(1));
        let pending = self
            .snapshot
            .interactions
            .values()
            .filter(|i| !i.expired && i.answer.is_none())
            .count();
        self.selected_interaction =
            self.selected_interaction.min(pending.saturating_sub(1));
        let selections = self
            .desktop
            .windows()
            .filter_map(|w| {
                match self.desktop.buffer(w.buffer).unwrap().content.kind {
                    crate::workspace::BufferKind::Tasks => {
                        Some((w.id, self.snapshot.tasks.len()))
                    }
                    crate::workspace::BufferKind::Inbox => {
                        Some((w.id, pending))
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        for (id, len) in selections {
            let view = self.desktop.viewport_mut(id).unwrap();
            view.selection = view.selection.min(len.saturating_sub(1));
        }
        retired
    }
    /// 在当前业务视图中移动选择，保持在有效记录范围
    pub fn navigate(&mut self, delta: isize) {
        if self.view == View::Agents || self.view == View::Components {
            self.navigate_agent(delta);
            return;
        }
        if self.view == View::Tasks
            && let Some(window) = self.desktop.focused()
            && let Some(buffer) = self
                .desktop
                .window(window)
                .and_then(|w| self.desktop.buffer(w.buffer))
        {
            self.selected_task = crate::task_graph::navigate(
                &buffer.content.items,
                self.selected_task,
                delta,
            );
            if let Ok(view) = self.desktop.viewport_mut(window) {
                view.selection = self.selected_task;
            }
            return;
        }
        let (index, len) = match self.view {
            View::Agents | View::Components => unreachable!(),
            View::Tasks => (&mut self.selected_task, self.snapshot.tasks.len()),
            View::Inbox => (
                &mut self.selected_interaction,
                self.snapshot
                    .interactions
                    .values()
                    .filter(|i| !i.expired && i.answer.is_none())
                    .count(),
            ),
        };
        *index = (*index as isize + delta)
            .clamp(0, len.saturating_sub(1) as isize) as usize;
        let selection = *index;
        if let Some(id) = self.desktop.focused()
            && let Ok(view) = self.desktop.viewport_mut(id)
        {
            view.selection = selection;
        }
    }
    /// 将明确提交文本解析为查询展示或待协调器确认的Command；模型由协调器执行
    pub fn command(&mut self, text: String) -> Result<Option<Command>> {
        let text = if text.trim().is_empty() {
            if self.pane().attachments.is_empty() {
                return Ok(None);
            }
            "请查看附图".into()
        } else {
            text
        };
        let tokens = crate::command_syntax::tokenize(&text);
        let mut words = tokens.iter().map(|token| token.value.as_str());
        let name = words.next().unwrap_or("");
        if let Some(syntax) = crate::commands::builtin_syntax(name) {
            syntax.parse(&text).map_err(Error::InvalidArguments)?;
        }
        if matches!(name, "/yolo" | "/approve") {
            return crate::approval_commands::command(self, &text);
        }
        if name == "/editor" {
            return self.command_editor(&tokens);
        }
        if name == "/keymap" {
            return self.command_keymap(&tokens);
        }
        if name == "/which-key" {
            return self.command_which_key(&tokens);
        }
        if name == "/describe-key" {
            return self.command_describe_key(&tokens);
        }
        if name == "/subagents" {
            return self.command_subagents();
        }
        if name == "/inputs" {
            return self.command_inputs(&tokens);
        }
        if name == "/buffers" {
            self.open_detail(crate::BufferKind::Buffers, false)?;
            return Ok(None);
        }
        self.auto_assign = !name.starts_with('/');
        if matches!(
            name,
            "/new-task"
                | "/inspect-task"
                | "/run-task"
                | "/dependencies"
                | "/split-task"
                | "/stop-task"
        ) {
            return self.command_task_controls(name, &text, &tokens);
        }
        if let Some(command) = self.command_queue(name, &text, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_context(name)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_workspace(name, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_taskdep(name, &text, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_role(name, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_agent_enabled(name, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_lua(name, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if name == "/messages" {
            self.open_messages()?;
            return Ok(None);
        }
        if name == "/help" {
            self.command_help();
            return Ok(None);
        }
        if name == "/quit" {
            self.command_quit()?;
            return Ok(None);
        }
        if let Some(command) = self.command_agent(name, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_tasks(name, &text, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_messages(name, &text, &tokens)? {
            return self.with_user_attachments(command).map(Some);
        }
        if name == "/model" {
            let Some(command) = self.command_model(&tokens)? else {
                return Ok(None);
            };
            return self.with_user_attachments(command).map(Some);
        }
        if name == "/thinking" {
            return self.thinking_command(words.collect());
        }
        if let Some(command) = self.command_compress(name)? {
            return self.with_user_attachments(command).map(Some);
        }
        if let Some(command) = self.command_task_create(name, &text)? {
            return self.with_user_attachments(command).map(Some);
        }
        if name.starts_with('/') {
            return Err(Error::InvalidArguments(format!(
                "未知命令 {name}，请输入 /help 查看可用命令"
            )));
        }
        let command = Command::SendMessage {
            agent: self.agent().ok_or_else(missing_agent)?.id,
            text,
            blocks: vec![],
        };
        self.with_user_attachments(command).map(Some)
    }
    /// 处理 `/editor [role 名称]`，打开外部编辑器
    fn command_editor(&mut self, tokens: &[Token]) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let target = words.next();
        let role = if target == Some("role") {
            words.next()
        } else {
            None
        };
        self.request_external_editor(role)?;
        Ok(None)
    }
    /// 处理 `/keymap`：导出当前键位或打开浏览器
    fn command_keymap(&mut self, tokens: &[Token]) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        if words.next() == Some("export") {
            let config = serde_json::to_string_pretty(&self.keymaps.config)?;
            self.keymap_help(config)?;
        } else {
            self.open_keymap_browser()?;
        }
        Ok(None)
    }
    /// 处理 `/which-key` 的开关覆盖并刷新提示
    fn command_which_key(
        &mut self,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        self.which_key.enabled_override = Some(match words.next() {
            Some("on") => true,
            Some("off") => false,
            _ => !self.which_key_enabled(),
        });
        self.sync_which_key();
        Ok(None)
    }
    /// 处理 `/describe-key`，在不执行动作的前提下展示解析结果
    fn command_describe_key(
        &mut self,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        let words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let keys = words
            .map(crate::keymap::parse_key)
            .collect::<Result<Vec<_>>>()?;
        if keys.is_empty() || keys.len() > 8 {
            return Err(Error::InvalidArguments(
                "/describe-key KEY [KEY...]，最多8键".into(),
            ));
        }
        let saved = self.input_state.clone();
        let mut explanations = vec![];
        for key in keys {
            let sources =
                self.keymaps.describe(&self.input_state, key).join("\n");
            let plan = crate::keys::resolve(self, key).map_or_else(
                || "未绑定动作".to_owned(),
                |(action, args)| {
                    if args.is_null() {
                        action
                    } else {
                        format!("{action} {args}")
                    }
                },
            );
            explanations.push(format!(
                "{} → {plan}\n{sources}",
                crate::keymap::key_name(key)
            ));
        }
        self.input_state = saved;
        self.keymap_help(format!(
            "模式：{}\n{}\n未执行动作",
            self.active_mode(),
            explanations.join("\n")
        ))?;
        Ok(None)
    }
    /// 展示当前焦点 agent 的内部子域运行树
    fn command_subagents(&mut self) -> Result<Option<Command>> {
        let agent = self.agent().ok_or_else(missing_agent)?.id;
        let mut rows =
            vec!["内部子域 · 父 Run / 子 Run / 深度 / 排空".to_owned()];
        for domain in self.snapshot.subagents.values().filter(|d| !d.read_only)
        {
            let mut root = domain;
            while let Some(parent) = root
                .parent_run
                .and_then(|id| self.snapshot.subagents.get(&id))
            {
                root = parent;
            }
            let owner = root.owner_agent.or_else(|| {
                root.parent_run
                    .and_then(|id| self.snapshot.runs.get(&id))
                    .map(|run| run.agent)
            });
            if owner != Some(agent) {
                continue;
            }
            let Some(run) = self.snapshot.runs.get(&domain.run) else {
                continue;
            };
            rows.push(format!(
                "{} / {} / {} / {} · {} · {} · {}\n{}",
                domain
                    .parent_run
                    .map_or_else(|| "会话".into(), |id| id.to_string(),),
                domain.run,
                domain.depth,
                if domain.drained {
                    "已排空"
                } else {
                    "执行中"
                },
                run_state_label(&run.state),
                domain.agent.role,
                domain.agent.model,
                run.text,
            ));
        }
        self.keymap_help(rows.join("\n\n"))?;
        Ok(None)
    }
    /// 展示待发送输入队列；可选ID限定单条记录
    fn command_inputs(&mut self, tokens: &[Token]) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let agent = self.agent().ok_or_else(missing_agent)?.id;
        let id = words
            .next()
            .map(|id| id.parse::<Id>())
            .transpose()
            .map_err(|_| {
                Error::InvalidArguments("输入 ID 须为正整数".into())
            })?;
        let detail = crate::input_queue::describe(&self.snapshot, agent, id);
        self.keymap_help(detail)?;
        Ok(None)
    }
    /// 解析命令参数中的记录数字ID
    fn parse_id(value: Option<&str>) -> Result<u64> {
        value.and_then(|v| v.parse::<u64>().ok()).ok_or_else(|| {
            Error::InvalidArguments(
                "缺少或无效的数字 ID，请传入正整数 ID".into(),
            )
        })
    }
    /// 解析输入队列的查看与编辑命令
    fn command_queue(
        &mut self,
        name: &str,
        text: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let command = match name {
            "/clear" => Command::ClearSession {
                agent: self.agent().ok_or_else(missing_agent)?.id,
            },
            "/interject" => Command::Interject {
                agent: self.agent().ok_or_else(missing_agent)?.id,
                text: raw_after(text, tokens, 1),
            },
            "/btw" => Command::StartBtw {
                agent: self.agent().ok_or_else(missing_agent)?.id,
                text: raw_after(text, tokens, 1),
            },
            "/withdraw" => Command::WithdrawInput {
                agent: self.agent().ok_or_else(missing_agent)?.id,
                id: words
                    .next()
                    .map(|id| Self::parse_id(Some(id)))
                    .transpose()?,
            },
            "/input-edit" => Command::UpdateInput {
                agent: self.agent().ok_or_else(missing_agent)?.id,
                id: Self::parse_id(words.next())?,
                text: raw_after(text, tokens, 2),
                blocks: vec![],
            },
            _ => return Ok(None),
        };
        Ok(Some(command))
    }
    /// 解析上下文重建与刷新命令
    fn command_context(&mut self, name: &str) -> Result<Option<Command>> {
        let command = match name {
            "/rebuild" => Command::RebuildContext {
                agent: self.agent().ok_or_else(missing_agent)?.id,
            },
            "/ctx-flush" => Command::FlushContext {
                agent: self.agent().ok_or_else(missing_agent)?.id,
            },
            _ => return Ok(None),
        };
        Ok(Some(command))
    }
    /// 解析工作区创建命令
    fn command_workspace(
        &mut self,
        name: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        if name != "/worktree" {
            return Ok(None);
        }
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let root = self.agent().ok_or_else(missing_agent)?.workspace.clone();
        let destination = words.next().ok_or_else(|| {
            Error::InvalidArguments(
                "缺少参数：请按 /worktree <目标路径> 格式输入".into(),
            )
        })?;
        Ok(Some(Command::CreateWorkspace {
            root,
            destination: std::path::PathBuf::from(destination),
        }))
    }
    /// 解析带依赖的显式任务创建命令
    fn command_taskdep(
        &mut self,
        name: &str,
        text: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        if name != "/taskdep" {
            return Ok(None);
        }
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let dependency = Self::parse_id(words.next())?;
        Ok(Some(Command::CreateTask {
            title: raw_after(text, tokens, 2),
            acceptance: "User acceptance required".into(),
            parent: None,
            dependencies: vec![dependency],
        }))
    }
    /// 读取角色文件并构造角色更新命令
    fn command_role(
        &mut self,
        name: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        if name != "/role" {
            return Ok(None);
        }
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let path = words.next().ok_or_else(|| {
            Error::InvalidArguments(
                "缺少参数：请按 /role <角色配置文件路径> 格式输入".into(),
            )
        })?;
        let mut role: Role =
            serde_json::from_str(&std::fs::read_to_string(path)?)?;
        if let Some(file) = &role.system_prompt_file {
            role.system_prompt = std::fs::read_to_string(
                std::path::Path::new(path)
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .join(file),
            )?;
        }
        Ok(Some(Command::UpdateRole(role)))
    }
    /// 解析指定 agent 的启用与停止命令
    fn command_agent_enabled(
        &mut self,
        name: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        if !matches!(name, "/stop" | "/start") {
            return Ok(None);
        }
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        Ok(Some(Command::SetAgentEnabled {
            agent: Self::parse_id(words.next())?,
            enabled: name == "/start",
        }))
    }
    /// 解析Lua工具装载与卸载命令
    fn command_lua(
        &mut self,
        name: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let command = match name {
            "/load" => {
                let path = words.next().ok_or_else(|| {
                    Error::InvalidArguments(
                        "缺少参数：请按 /load <工具定义路径> 格式输入".into(),
                    )
                })?;
                let definition: LuaToolDefinition =
                    serde_json::from_str(&std::fs::read_to_string(path)?)?;
                Command::LoadLua(definition)
            }
            "/unload" => Command::UnloadTool {
                name: words
                    .next()
                    .ok_or_else(|| {
                        Error::InvalidArguments(
                            "缺少参数：请按 /unload <工具名称> 格式输入".into(),
                        )
                    })?
                    .into(),
            },
            _ => return Ok(None),
        };
        Ok(Some(command))
    }
    /// 在消息区展示当前可用命令目录
    fn command_help(&mut self) {
        let message = self.translation.fields(
            "help-command-list",
            [(
                "commands",
                self.commands
                    .iter()
                    .map(|command| command.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" · "),
            )],
        );
        self.notify(crate::notifications::Level::Info, message);
    }
    /// 通过统一退出动作结束界面，保留运行时关闭链
    fn command_quit(&mut self) -> Result<()> {
        crate::actions::execute(self, "ui.quit", &serde_json::Value::Null)?;
        Ok(())
    }
    /// 解析普通 agent 创建参数并采用冻结默认角色
    fn command_agent(
        &mut self,
        name: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        if name != "/agent" {
            return Ok(None);
        }
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let agent_name = words
            .next()
            .ok_or_else(|| {
                Error::InvalidArguments(
                    "缺少 agent 名称，请按 /agent <名称> <角色> 格式输入"
                        .into(),
                )
            })?
            .into();
        let role = words
            .next()
            .map(str::to_owned)
            .or_else(|| self.default_role.clone())
            .or_else(|| self.snapshot.roles.keys().next().cloned())
            .ok_or_else(|| {
                Error::InvalidArguments(
                    "缺少角色参数且无可用默认角色，请按 /agent <名称> <角色> 格式输入"
                        .into(),
                )
            })?;
        let model = words.next().map(str::to_owned).unwrap_or_default();
        let workspace = words
            .next()
            .map(std::path::PathBuf::from)
            .or_else(|| self.agent().map(|a| a.workspace.clone()))
            .unwrap_or(std::env::current_dir()?);
        Ok(Some(Command::CreateAgent {
            name: agent_name,
            role,
            model,
            workspace,
        }))
    }
    /// 解析任务分配、修订流转、交接与返工命令
    fn command_tasks(
        &mut self,
        name: &str,
        text: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let command = match name {
            "/assign" => {
                let task = Self::parse_id(words.next())?;
                let agent = Self::parse_id(words.next())?;
                Command::AssignTask {
                    task,
                    agent,
                    revision: self.task_revision(task)?,
                }
            }
            "/pause" | "/resume" | "/cancel" | "/accept" => {
                let task = Self::parse_id(words.next())?;
                let revision = self.task_revision(task)?;
                match name {
                    "/pause" => Command::Pause { task, revision },
                    "/resume" => Command::Resume { task, revision },
                    "/cancel" => Command::Cancel {
                        task,
                        revision,
                        cascade: true,
                    },
                    _ => Command::Accept { task, revision },
                }
            }
            "/handoff" => {
                let task = Self::parse_id(words.next())?;
                let agent = Self::parse_id(words.next())?;
                Command::Handoff {
                    task,
                    agent,
                    revision: self.task_revision(task)?,
                }
            }
            "/rework" => {
                let task = Self::parse_id(words.next())?;
                Command::Rework {
                    task,
                    revision: self.task_revision(task)?,
                    instruction: raw_after(text, tokens, 2),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(command))
    }
    /// 解析交互回答与向其他 agent 发送消息的命令
    fn command_messages(
        &mut self,
        name: &str,
        text: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let command = match name {
            "/answer" => Command::Answer {
                interaction: Self::parse_id(words.next())?,
                answer: raw_after(text, tokens, 2),
            },
            "/send" => Command::Send {
                from: self.agent().ok_or_else(missing_agent)?.id,
                to: Self::parse_id(words.next())?,
                task: None,
                reply_to: None,
                text: raw_after(text, tokens, 2),
            },
            _ => return Ok(None),
        };
        Ok(Some(command))
    }
    /// 查询默认模型或构造默认与当前模型切换命令
    fn command_model(&mut self, tokens: &[Token]) -> Result<Option<Command>> {
        let mut words = tokens.iter().skip(1).map(|t| t.value.as_str());
        let model = words.next().ok_or_else(|| {
            Error::InvalidArguments(
                "缺少模型名称，请按 /model <模型名> 或 /model default 查看"
                    .into(),
            )
        })?;
        if model == "default" {
            if let Some(model) = words.next() {
                return Ok(Some(Command::SetDefaultModel(model.into())));
            }
            let message = self.translation.fields(
                "default-model",
                [
                    (
                        "model",
                        self.snapshot.default_model.clone().unwrap_or_else(
                            || self.translation.label("default-model-first"),
                        ),
                    ),
                    ("source", self.snapshot.default_model_source.clone()),
                ],
            );
            self.notify(crate::notifications::Level::Info, message);
            return Ok(None);
        }
        Ok(Some(Command::ChangeModel {
            agent: self
                .agent()
                .ok_or_else(|| Error::Unknown("agent".into()))?
                .id,
            model: model.into(),
        }))
    }
    /// 解析上下文压缩命令
    fn command_compress(&mut self, name: &str) -> Result<Option<Command>> {
        if name != "/compress" {
            return Ok(None);
        }
        Ok(Some(Command::Compress {
            agent: self
                .agent()
                .ok_or_else(|| Error::Unknown("agent".into()))?
                .id,
        }))
    }
    /// 通过共享任务语法解析显式任务创建
    fn command_task_create(
        &mut self,
        name: &str,
        text: &str,
    ) -> Result<Option<Command>> {
        if name != "/task" {
            return Ok(None);
        }
        let agent = self.agent().ok_or_else(missing_agent)?.id;
        Ok(Some(magumu_session_api::command_syntax::task::command(
            text,
            agent,
            vec![],
        )?))
    }
    /// 已展开指导资料作为普通用户数据提交，正文中的 @ 不再次解释为文件。
    pub(crate) fn expanded_user_message(
        &mut self,
        text: String,
    ) -> Result<Option<Command>> {
        let command = Command::SendMessage {
            agent: self.agent().ok_or_else(missing_agent)?.id,
            text,
            blocks: vec![],
        };
        self.with_user_attachments(command).map(Some)
    }
    /// 两条用户消息入口共享显式图片附件及清理路径。
    fn with_user_attachments(&mut self, command: Command) -> Result<Command> {
        let command = match command {
            Command::UpdateInput {
                agent,
                id,
                text,
                mut blocks,
            } => {
                blocks.extend(
                    self.pane()
                        .attachments
                        .iter()
                        .cloned()
                        .map(|image| ContentBlock::Image { image }),
                );
                magumu_session_api::attachments::validate_blocks(&blocks)?;
                self.pane().cancel_attachment_read();
                self.pane().attachments.clear();
                self.auto_assign = false;
                Command::UpdateInput {
                    agent,
                    id,
                    text,
                    blocks,
                }
            }
            Command::StartTask {
                agent,
                title,
                acceptance,
                budget,
                mut blocks,
            } => {
                blocks.extend(
                    self.pane()
                        .attachments
                        .iter()
                        .cloned()
                        .map(|image| ContentBlock::Image { image }),
                );
                magumu_session_api::attachments::validate_blocks(&blocks)?;
                self.pane().cancel_attachment_read();
                self.pane().attachments.clear();
                self.auto_assign = false;
                Command::StartTask {
                    agent,
                    title,
                    acceptance,
                    budget,
                    blocks,
                }
            }
            Command::SendMessage {
                agent,
                text,
                mut blocks,
            } => {
                blocks.extend(
                    self.pane()
                        .attachments
                        .iter()
                        .cloned()
                        .map(|image| ContentBlock::Image { image }),
                );
                magumu_session_api::attachments::validate_blocks(&blocks)?;
                self.pane().cancel_attachment_read();
                self.pane().attachments.clear();
                self.auto_assign = false;
                Command::SendMessage {
                    agent,
                    text,
                    blocks,
                }
            }
            Command::CreateTask {
                title,
                acceptance,
                parent,
                dependencies,
            } if !self.pane().attachments.is_empty() => {
                let blocks = self
                    .pane()
                    .attachments
                    .iter()
                    .cloned()
                    .map(|image| ContentBlock::Image { image })
                    .collect::<Vec<_>>();
                magumu_session_api::attachments::validate_blocks(&blocks)?;
                self.pane().cancel_attachment_read();
                self.pane().attachments.clear();
                Command::CreateTaskWithContent {
                    title,
                    acceptance,
                    parent,
                    dependencies,
                    blocks,
                }
            }
            command => command,
        };
        Ok(command)
    }
    fn task_revision(&self, id: Id) -> Result<u64> {
        self.snapshot
            .tasks
            .get(&id)
            .map(|t| t.revision)
            .ok_or_else(|| Error::Unknown(format!("task {id}")))
    }
}

/// 普通头部按token解释，正文直接截取原始字节，保留内部空白和引号
fn raw_after(
    text: &str,
    tokens: &[crate::command_syntax::Token],
    index: usize,
) -> String {
    tokens
        .get(index)
        .map(|token| text[token.range.start..].to_owned())
        .unwrap_or_default()
}

fn missing_agent() -> Error {
    Error::Unknown(
        "未找到当前 agent，请先通过 /agent <名称> <角色> 创建或选择".into(),
    )
}

fn run_state_label(state: &magumu_session_api::RunState) -> &'static str {
    use magumu_session_api::RunState;
    match state {
        RunState::Compressing => "压缩中",
        RunState::Queued => "排队中",
        RunState::Generating => "生成中",
        RunState::ExecutingTools => "执行工具中",
        RunState::AwaitingInput => "等待输入",
        RunState::Cancelling => "取消中",
        RunState::Completed => "已完成",
        RunState::Cancelled => "已取消",
        RunState::Failed => "失败",
        RunState::Interrupted => "已中断",
    }
}

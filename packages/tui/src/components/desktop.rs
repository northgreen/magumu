//! LocalSet上的会话装配与输入入口；Ui只在同步区段借用，绘制只读已准备画面
use crate::{Bindings, Ui, key_action};
use composition_compat::Contract;
use composition_host::Scope;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use magumu_session_api::{Client, Command, Error, Result, Snapshot};
use ratatui::{Frame, layout::Rect};
use std::{cell::RefCell, rc::Rc};

const INPUT: &str = "ui.input/v2";

#[cfg(test)]
#[path = "desktop_discovery_tests.rs"]
mod discovery_tests;

#[cfg(test)]
#[path = "btw_views_tests.rs"]
mod btw_views_tests;

#[cfg(test)]
mod prepared_snapshot_tests {
    use super::*;
    #[tokio::test]
    async fn mounted_desktop_moves_snapshot_and_cleans_cancelled_tickets() {
        tokio::task::LocalSet::new()
            .run_until(async {
                use composition_host::Application;
                use magumu_run_controller::{
                    AgentSettings, DemoModel, Journal, Model, Tools,
                    start_in_application,
                };
                use magumu_session_api::*;
                let app = Application::new();
                let magumu_run_controller::StartedSession {
                    client,
                    runtime: _runtime,
                } = start_in_application(
                    app.clone(),
                    AgentSettings::demo(),
                    std::collections::BTreeMap::from([(
                        "demo".into(),
                        Rc::new(DemoModel) as Rc<dyn Model>,
                    )]),
                    Tools::in_application(app.clone()),
                    Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap();
                let desktop =
                    DesktopSession::mount(&client, Bindings::default())
                        .await
                        .unwrap();
                let snapshot = Snapshot {
                    notices: vec!["owned native snapshot".repeat(65536)],
                    ..Default::default()
                };
                let source_allocation = snapshot.notices[0].as_ptr() as usize;
                desktop.apply_prepared_snapshot(snapshot).await.unwrap();
                assert_eq!(
                    desktop.state.borrow().snapshot.notices[0].as_ptr()
                        as usize,
                    source_allocation
                );
                let caller =
                    desktop.services.borrow().scope.context().identity();
                let ticket = desktop
                    .state
                    .borrow_mut()
                    .prepared_snapshots
                    .reserve(Snapshot::default(), caller)
                    .unwrap();
                let object = desktop.services.borrow().control_object.clone();
                let lease = object.pin_live_owner().await.unwrap();
                let pending = PendingSnapshot {
                    state: Rc::downgrade(&desktop.state),
                    ticket,
                    lease: Some(lease),
                };
                let (entered, started) = tokio::sync::oneshot::channel();
                let task = tokio::task::spawn_local(async move {
                    let _pending = pending;
                    entered.send(()).unwrap();
                    std::future::pending::<()>().await;
                });
                started.await.unwrap();
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
                assert!(
                    desktop.state.borrow().prepared_snapshots.pending.is_none()
                );
                let newer = desktop
                    .state
                    .borrow_mut()
                    .prepared_snapshots
                    .reserve(Snapshot::default(), caller)
                    .unwrap();
                assert!(newer > ticket);
                let object = desktop.services.borrow().control_object.clone();
                let lease = object.pin_live_owner().await.unwrap();
                let pending = PendingSnapshot {
                    state: Rc::downgrade(&desktop.state),
                    ticket: newer,
                    lease: Some(lease),
                };
                let control = desktop.services.borrow().control.clone();
                assert!(control.snapshot_ready(ticket).await.unwrap().is_err());
                assert_eq!(
                    desktop
                        .state
                        .borrow()
                        .prepared_snapshots
                        .pending
                        .as_ref()
                        .unwrap()
                        .0,
                    newer
                );
                assert!(
                    desktop
                        .state
                        .borrow_mut()
                        .prepared_snapshots
                        .take(newer, desktop.root.context().identity())
                        .is_err()
                );
                drop(pending);
                desktop
                    .apply_prepared_snapshot(Snapshot::default())
                    .await
                    .unwrap();
                let contract = super::super::control::contract();
                assert_eq!(
                    contract.methods["snapshot_ready"].arguments.len(),
                    1
                );
                assert!(matches!(
                    contract.methods["snapshot_ready"].arguments[0],
                    composition_compat::Shape::Integer {
                        signed: false,
                        bits: 64
                    }
                ));
                app.shutdown().await.unwrap();
            })
            .await;
    }
}

#[derive(Default)]
pub(crate) struct PreparedSnapshots {
    next: u64,
    pending: Option<(u64, composition_core::BindingId, Snapshot)>,
}
impl PreparedSnapshots {
    #[cfg(test)]
    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    fn reserve(
        &mut self,
        snapshot: Snapshot,
        caller: composition_core::BindingId,
    ) -> Result<u64> {
        if self.pending.is_some() {
            return Err(Error::InvalidTransition(
                "快照正在更新中，请稍后重试".into(),
            ));
        }
        let ticket = self.next.checked_add(1).ok_or_else(|| {
            Error::InvalidTransition("快照提交票据已耗尽".into())
        })?;
        self.next = ticket;
        self.pending = Some((ticket, caller, snapshot));
        Ok(ticket)
    }
    pub(super) fn take(
        &mut self,
        ticket: u64,
        caller: composition_core::BindingId,
    ) -> Result<Snapshot> {
        if !self.pending.as_ref().is_some_and(|(current, owner, _)| {
            *current == ticket && *owner == caller
        }) {
            return Err(Error::InvalidTransition("快照提交票据已失效".into()));
        }
        Ok(self.pending.take().unwrap().2)
    }
}

struct PendingSnapshot {
    state: std::rc::Weak<RefCell<Ui>>,
    ticket: u64,
    lease: Option<composition_core::CallLease>,
}
impl Drop for PendingSnapshot {
    fn drop(&mut self) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let mut state = state.borrow_mut();
        if state
            .prepared_snapshots
            .pending
            .as_ref()
            .is_some_and(|(ticket, _, _)| *ticket == self.ticket)
        {
            let snapshot = state.prepared_snapshots.pending.take().unwrap().2;
            let lease = self.lease.take();
            // 取消仅撤销票据，数据释放与代码保活交给后台实际任务。
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn_blocking(move || {
                    drop(snapshot);
                    drop(lease);
                });
            } else {
                drop(snapshot);
                drop(lease);
            }
        }
    }
}

/// 公开扩展Desktop契约，不包含宿主快照、输入或清理控制面
pub fn desktop_contract() -> Contract {
    super::desktop_service::contract()
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("界面组件调用失败：{error}"))
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
/// 可信宿主输入事件；业务命令仍须由协调器确认，不乐观提交Snapshot
pub enum InputAction {
    /// 派发语义动作，不绕过动作Schema和目标复核
    Invoke {
        /// 动作身份
        action: String,
        /// 无能力JSON参数
        args: serde_json::Value,
    },
    /// 原子发布校验后的键位定义
    ConfigureKeymap(crate::keymap::Config),
    /// 物理键事件，走本地匹配器
    Key(KeyEvent),
    /// 粘贴到当前模式接受的编辑位置
    Paste(String),
    /// 终端单元格坐标的鼠标事件
    Mouse(MouseEvent),
    /// 用权威快照重新同步本地业务副本
    Snapshot(Box<Snapshot>),
    /// 连续sequence正文增量；整批预检后才修改副本
    TextDeltas(Vec<magumu_session_api::Event>),
    /// 准备指定终端尺寸的可见内容，不直接paint
    Prepare {
        /// 终端列数
        width: u16,
        /// 终端行数
        height: u16,
    },
    /// 更新状态提示
    Notice(String),
    /// 只返回当前提交标记
    State,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.input.reply", version = 2)]
/// 输入处理生成的宿主提交结果；command尚未代表业务执行成功
pub struct InputReply {
    /// 待转交agent协调器的命令
    pub command: Option<Command>,
    /// 可自动分配的目标agent身份
    pub auto_assign: Option<magumu_session_api::Id>,
    /// UI请求退出；是否关闭agent由外层宿主决定
    pub quitting: bool,
}
/// Desktop唯一可变状态位于原生服务中；终端只持只读绘制视图
#[derive(Clone)]
pub struct DesktopSession {
    owner_thread: std::thread::ThreadId,
    btw: Rc<RefCell<super::btw_views::Views>>,
    btw_commands: Rc<tokio::sync::Mutex<()>>,
    terminal_changes: tokio::sync::watch::Sender<u64>,
    embedded: Rc<
        RefCell<
            Option<(
                composition_host::Scope,
                composition_host::InstalledComponent,
            )>,
        >,
    >,
    changed: tokio::sync::watch::Receiver<u64>,
    state: Rc<RefCell<Ui>>,
    services: Rc<RefCell<DesktopServices>>,
    refresh: Rc<tokio::sync::Mutex<()>>,
    root: Scope,
}
/// 只读派生缓存计量；共享正文与业务快照分开，字节数为保守容量上界。
#[derive(Clone, Copy, Debug)]
pub struct CacheUsage {
    /// 本Desktop在进程Markdown缓存中持有的项数。
    pub markdown_entries: usize,
    /// 本Desktop按展开容量计费的Markdown缓存字节数。
    pub markdown_bytes: usize,
    /// 进程全部Desktop共享的Markdown缓存容量上限。
    pub markdown_budget: usize,
    /// 历史缓存只保留已投影消息的结束位置，原文来自业务Snapshot。
    pub history_messages: usize,
    /// 历史缓存持有的语义块数，块内不可变行使用Arc共享。
    pub history_blocks: usize,
    /// 与可见Buffer/宽度/分页绑定的派生排版分区数。
    pub wrapped_partitions: usize,
}
struct DesktopServices {
    native_providers: (
        Option<composition_core::BindingId>,
        Option<composition_core::BindingId>,
    ),
    discovery: tokio::sync::watch::Receiver<u64>,
    refresh_pending: bool,
    retiring: Vec<Scope>,
    scope: Scope,
    input: super::input::InputServiceClient,
    control: super::control::ControlClient,
    control_object: composition_compat::Object,
    providers: (
        Option<composition_core::BindingId>,
        Option<composition_core::BindingId>,
    ),
}
impl DesktopServices {
    fn begin_refresh(&mut self, force: bool, revoked: bool) -> bool {
        if !force
            && !revoked
            && !self.refresh_pending
            && matches!(self.discovery.has_changed(), Ok(false))
        {
            return false;
        }
        // 只消费查询开始前的通知；等待期间发布的新图留给下一轮。
        self.discovery.borrow_and_update();
        self.refresh_pending = true;
        true
    }
}
impl DesktopSession {
    pub(crate) async fn apply_prepared_snapshot(
        &self,
        snapshot: Snapshot,
    ) -> Result<InputReply> {
        self.apply_snapshot_when_ready(snapshot, std::future::ready(()))
            .await
    }

    /// 收到快照后等待展示准备提交，再沿受管票据替换；取消时后台释放候选。
    pub(crate) async fn apply_snapshot_when_ready<G>(
        &self,
        snapshot: Snapshot,
        ready: impl std::future::Future<Output = G>,
    ) -> Result<InputReply> {
        self.refresh_services(false).await?;
        let (control, caller, object) = {
            let services = self.services.borrow();
            (
                services.control.clone(),
                services.scope.context().identity(),
                services.control_object.clone(),
            )
        };
        object.check_grants().map_err(bridge)?;
        let lease = object.pin_live_owner().await.map_err(bridge)?;
        let ticket = self
            .state
            .borrow_mut()
            .prepared_snapshots
            .reserve(snapshot, caller)?;
        let _pending = PendingSnapshot {
            state: Rc::downgrade(&self.state),
            ticket,
            lease: Some(lease),
        };
        let _ready = ready.await;
        let reply = control.snapshot_ready(ticket).await.map_err(bridge)??;
        self.sync_btw()?;
        Ok(reply)
    }
    /// 显式装配或退役交互终端；禁用时同步回收全部PTY及内部进程。
    pub async fn configure_terminal(
        &self,
        settings: crate::embedded_terminal::Settings,
    ) -> Result<()> {
        settings.validate()?;
        let previous = self.embedded.borrow_mut().take();
        if let Some((scope, service)) = previous {
            scope.close().await.map_err(bridge)?;
            service.retire().await.map_err(bridge)?;
        }
        if settings.enabled {
            let changes = self.terminal_changes.clone();
            let installed = crate::embedded_terminal::install(
                &self.application(),
                &self.root.context(),
                self.state.clone(),
                changes,
                settings,
            )
            .await
            .map_err(bridge)?;
            *self.embedded.borrow_mut() = Some(installed);
        }
        Ok(())
    }
    /// 应用显式语言和已获准读取的资源，不变更模型规则或业务历史。
    pub fn configure_localization(
        &self,
        language: magumu_i18n::Locale,
        resources: Vec<crate::localization::Registration>,
    ) -> Result<()> {
        let localization = self
            .state
            .borrow()
            .localization
            .clone()
            .ok_or_else(|| Error::Protocol("本地化服务未安装".into()))?;
        localization
            .configure(language, resources)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        self.state.borrow_mut().sync_localization()
    }

    pub(crate) fn take_editor_request(
        &self,
    ) -> Option<crate::external_editor::Request> {
        self.state.borrow_mut().editor_request.take()
    }
    /// 最近一次外部编辑器失败；保留类型和原始诊断，译文仅作显示外壳。
    pub fn editor_failure(&self) -> Option<crate::external_editor::Failure> {
        self.state.borrow().editor_failure.clone()
    }
    pub(crate) fn report_editor_failure(
        &self,
        failure: crate::external_editor::Failure,
    ) {
        self.state.borrow_mut().report_editor_failure(failure);
    }
    pub(crate) fn apply_external_editor(
        &self,
        target: crate::external_editor::Target,
        text: String,
    ) -> Result<Option<Command>> {
        self.state.borrow_mut().apply_external_draft(target, text)
    }
    /// 可信宿主注入独立附件根；不会将Store读能力授予普通组件。
    pub fn configure_attachment_store(
        &self,
        store: magumu_session_api::AttachmentStore,
    ) {
        self.state.borrow_mut().image_store = Some(store);
    }
    /// 在首帧前注入可信宿主的项目来源状态。
    pub fn configure_project_trust(&self, status: String) {
        self.state.borrow_mut().project_trust = status;
    }
    /// 可信宿主在挂载终端前提交显示预算；普通Surface没有原图读取能力。
    pub fn configure_images(
        &self,
        settings: crate::configuration::ImageSettings,
    ) -> Result<()> {
        settings.validate()?;
        self.state.borrow_mut().image_settings = settings;
        Ok(())
    }
    /// 可信宿主冻结普通 `/agent 名称` 的默认角色；显式角色及恢复身份沿用原值。
    /// 应在接收首个输入前调用，角色须已存在于权威快照中。
    pub fn configure_default_role(&self, role: String) -> Result<()> {
        let mut state = self.state.borrow_mut();
        if !state.snapshot.roles.contains_key(&role) {
            return Err(Error::InvalidArguments(format!(
                "unknown role {role}"
            )));
        }
        state.default_role = Some(role);
        Ok(())
    }
    /// 观察当前缓存容量与共享索引规模，不触发内容解析或完整快照传输。
    pub fn cache_usage(&self) -> CacheUsage {
        let state = self.state.borrow();
        let (entries, bytes, budget) =
            crate::render::markdown::usage(state.diagram_cache_owner);
        let (messages, blocks) = crate::render::content::history_usage(&state);
        let wrapped_partitions = state.wrap_cache.borrow().len();
        CacheUsage {
            markdown_entries: entries,
            markdown_bytes: bytes,
            markdown_budget: budget,
            history_messages: messages,
            history_blocks: blocks,
            wrapped_partitions,
        }
    }
    /// 可信宿主装配入口，不在公开Desktop契约中导出主题控制能力
    pub fn appearance(&self) -> Option<super::appearance::Appearance> {
        self.state.borrow().appearance.clone()
    }
    /// 仅供可信原生宿主装配后代，不在跨语言Desktop契约中导出
    pub fn owner_context(&self) -> composition_compat::GuestContext {
        self.root.context()
    }
    pub(crate) fn application(&self) -> composition_host::Application {
        self.root.application()
    }
    /// 在Client的Application内装配UI及子作用域，等待agent初始快照后才安装
    ///
    /// 仅在LocalSet调用；组件调用错误转Protocol，键位错误保持Configuration
    pub async fn mount(client: &Client, bindings: Bindings) -> Result<Self> {
        let snapshot = client.snapshot().await?;
        Self::mount_in_application(client.application(), bindings, snapshot)
            .await
    }
    /// 在UI本地Application内消费拥有型快照并装配完整界面。
    /// 调用方须在持有该Application的LocalSet内推进整个会话。
    pub async fn mount_in_application(
        application: composition_host::Application,
        bindings: Bindings,
        snapshot: Snapshot,
    ) -> Result<Self> {
        Self::mount_snapshot(application, bindings, snapshot, false).await
    }
    /// 在同一真实应用内建立受限主界面，Agent 服务稍后接入。
    pub async fn mount_bootstrap(
        application: &composition_host::Application,
        bindings: Bindings,
    ) -> Result<Self> {
        Self::mount_snapshot(
            application.clone(),
            bindings,
            Snapshot::default(),
            true,
        )
        .await
    }
    async fn mount_snapshot(
        application: composition_host::Application,
        bindings: Bindings,
        snapshot: Snapshot,
        bootstrap: bool,
    ) -> Result<Self> {
        let owner_thread = std::thread::current().id();
        let started = std::time::Instant::now();
        let (changes, changed) = tokio::sync::watch::channel(0_u64);
        let root = application
            .scope("ui.session", vec![])
            .await
            .map_err(bridge)?;
        let state = Rc::new(RefCell::new(Ui::empty(snapshot)));
        let localization = crate::localization::install(
            &application,
            &root.context(),
            changes.clone(),
        )
        .await
        .map_err(bridge)?;
        state.borrow_mut().localization = Some(localization);
        crate::startup_stage("desktop.localization", started);
        state.borrow_mut().editor_settings = bindings.external_editor.clone();
        state
            .borrow_mut()
            .configure_notifications(bindings.notifications);
        let appearance = super::appearance::install(
            &application,
            &root.context(),
            changes.clone(),
        )
        .await
        .map_err(bridge)?;
        super::theme_provider::install_default(&application, &root.context())
            .await
            .map_err(bridge)?;
        crate::diagram::install(&application, &root.context())
            .await
            .map_err(bridge)?;
        appearance
            .refresh_source(&application, &root.context())
            .await
            .map_err(bridge)?;
        state.borrow_mut().appearance = Some(appearance);
        crate::startup_stage("desktop.appearance", started);
        if !bootstrap {
            super::vcs_status::install(
                &application,
                &root.context(),
                state.clone(),
                changes.clone(),
            )
            .await?;
        }
        super::desktop_service::install(
            &application,
            &root.context(),
            state.clone(),
            changes.clone(),
        )
        .await
        .map_err(bridge)?;
        super::content::install(&application, &root.context(), state.clone())
            .await?;
        crate::startup_stage("desktop.content", started);
        super::command_registry::install(
            &application,
            &root.context(),
            changes.clone(),
        )
        .await?;
        if !bootstrap {
            super::builtin_commands::install(&application, &root.context())
                .await?;
        }
        crate::localization::commands::install(&application, &root.context())
            .await?;
        crate::diagram::install_commands(
            &application,
            &root.context(),
            state.clone(),
            changes.clone(),
        )
        .await
        .map_err(bridge)?;
        super::workspace::install(&application, &root.context()).await?;
        crate::startup_stage("desktop.commands", started);
        super::clipboard::install(
            &application,
            &root.context(),
            bindings.clipboard.clone(),
        )
        .await?;
        if !bootstrap {
            super::editor::install(
                &application,
                &root.context(),
                state.clone(),
            )
            .await?;
        }
        let native_editor = application
            .provider(super::editor::INTERFACE)
            .await
            .map_err(bridge)?;
        state.borrow_mut().native_editor = native_editor;
        super::completion::install(&application, &root.context()).await?;
        let native_completion = application
            .provider(super::completion::INTERFACE)
            .await
            .map_err(bridge)?;
        state.borrow_mut().native_completion = native_completion;
        super::providers::install(
            &application,
            &root.context(),
            changes.clone(),
            state.clone(),
        )
        .await?;
        state
            .borrow_mut()
            .configure_keymap(bindings.compiled()?.config)?;
        crate::startup_stage("desktop.providers", started);
        let action_directory = state.borrow().action_directory.clone();
        super::action_registry::install(
            &application,
            &root.context(),
            action_directory,
        )
        .await?;
        let keymap_directory = state.borrow().keymap_directory.clone();
        super::keymap::install(&application, &root.context(), keymap_directory)
            .await?;
        if !bootstrap {
            super::tool_presenters::install(
                &application,
                &root.context(),
                state.clone(),
                changes.clone(),
            )
            .await?;
        }
        super::input::install(&application, &root.context(), bindings).await?;
        crate::startup_stage("desktop.input", started);

        // 所有装配完成后冻结初始提供者，避免首轮监视被误判成替换并撤销长历史准备
        let diagram_provider = application
            .provider(crate::diagram::INTERFACE)
            .await
            .map_err(bridge)?;
        state.borrow_mut().diagram_provider = diagram_provider;

        // 先订阅再读取权威身份，装配与查询期间的变化保持未读。
        let discovery = application.runtime().subscribe_discovery();
        let scope = application
            .scope_in(
                &root.context(),
                "tui.terminal",
                vec![INPUT.into(), super::control::INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let input = scope.require(INPUT).await.map_err(bridge)?;
        let input =
            super::input::InputServiceClient::new(input, scope.context())
                .map_err(bridge)?;
        let control = scope
            .require(super::control::INTERFACE)
            .await
            .map_err(bridge)?;
        let control_object = control.clone();
        let control =
            super::control::ControlClient::new(control, scope.context())
                .map_err(bridge)?;
        let btw = super::btw_views::Views::new(&state.borrow().snapshot);
        let native_providers = (
            application.provider(INPUT).await.map_err(bridge)?,
            application
                .provider(super::control::INTERFACE)
                .await
                .map_err(bridge)?,
        );
        Ok(Self {
            owner_thread,
            btw: Rc::new(RefCell::new(btw)),
            btw_commands: Rc::new(tokio::sync::Mutex::new(())),
            terminal_changes: changes.clone(),
            embedded: Rc::new(RefCell::new(None)),
            changed,
            state,
            services: Rc::new(RefCell::new(DesktopServices {
                native_providers,
                discovery,
                refresh_pending: false,
                retiring: Vec::new(),
                scope,
                input,
                control,
                control_object,
                providers: (
                    application.provider(INPUT).await.map_err(bridge)?,
                    application
                        .provider(super::control::INTERFACE)
                        .await
                        .map_err(bridge)?,
                ),
            })),
            refresh: Rc::new(tokio::sync::Mutex::new(())),
            root,
        })
    }
    /// 批准后的真实 Agent 接入原 Desktop，保留窗口及其内容身份。
    pub async fn attach_agent(&self, client: &Client) -> Result<()> {
        self.attach_snapshot(client.snapshot().await?).await
    }
    /// 接入当前运行的展示视图，保留首屏 Desktop 和窗口身份。
    pub async fn attach_current_display(&self) -> Result<()> {
        let snapshot = super::bridge::initial_display(self).await?;
        self.attach_snapshot(snapshot).await
    }

    /// 将批准后的拥有型快照接入原Desktop，保留窗口及其内容身份。
    /// Agent服务由共享core提供，装配及快照提交在UI线程内完成。
    pub async fn attach_snapshot(&self, snapshot: Snapshot) -> Result<()> {
        let application = self.application();
        super::tool_presenters::install(
            &application,
            &self.root.context(),
            self.state.clone(),
            self.terminal_changes.clone(),
        )
        .await?;
        super::vcs_status::install(
            &application,
            &self.root.context(),
            self.state.clone(),
            self.terminal_changes.clone(),
        )
        .await?;
        super::builtin_commands::install(&application, &self.root.context())
            .await?;
        super::editor::install(
            &application,
            &self.root.context(),
            self.state.clone(),
        )
        .await?;
        let native_editor = application
            .provider(super::editor::INTERFACE)
            .await
            .map_err(bridge)?;
        self.state.borrow_mut().native_editor = native_editor;
        // 展示目录装配完成后再发布 Agent 快照，首屏准备沿用原 Desktop。
        self.apply_prepared_snapshot(snapshot).await?;
        Ok(())
    }
    /// 经当前输入服务处理事件；StaleActivation/TargetChanged时刷新门面后重试一次
    ///
    /// 不跨await持Ui或服务表借用，其他错误原样转交为业务/Protocol错误
    pub async fn dispatch(&self, action: InputAction) -> Result<InputReply> {
        debug_assert_eq!(std::thread::current().id(), self.owner_thread);
        self.refresh_services(false).await?;
        let input = self.services.borrow().input.clone();
        if matches!(action, InputAction::Prepare { .. }) {
            self.sync_btw()?;
        }
        let mut reply = match input.dispatch(action.clone()).await {
            Err(composition_compat::Error::Core(
                composition_core::Error::StaleActivation
                | composition_core::Error::TargetChanged,
            )) => {
                self.refresh_services(true).await?;
                let input = self.services.borrow().input.clone();
                input.dispatch(action).await.map_err(bridge)?
            }
            result => result.map_err(bridge)?,
        }?;
        self.reap_btw()?;
        self.route_btw_reply(&mut reply)?;
        Ok(reply)
    }
    fn route_btw_reply(&self, reply: &mut InputReply) -> Result<()> {
        self.reap_btw()?;
        // 先把旧支线的关闭交给受管提交队列，再提交同所有者的新问题。
        if matches!(&reply.command, Some(Command::StartBtw { text, .. })
            if !text.trim().is_empty())
            && self.state.borrow().pending_actions.iter().any(|reply| {
                matches!(reply.command, Some(Command::CloseBtw { .. }))
            })
        {
            self.state
                .borrow_mut()
                .pending_actions
                .push_back(InputReply {
                    command: reply.command.take(),
                    auto_assign: reply.auto_assign,
                    quitting: false,
                });
            return Ok(());
        }
        if let Some(Command::CloseBtw { run }) = &reply.command {
            return self
                .btw
                .borrow_mut()
                .close(&mut self.state.borrow_mut().desktop, *run)
                .map_err(|e| Error::InvalidTransition(e.to_string()));
        }
        let Some(Command::StartBtw { agent, text }) = &reply.command else {
            return Ok(());
        };
        let opening = text.trim().is_empty();
        let mut state = self.state.borrow_mut();
        let Ui {
            desktop, snapshot, ..
        } = &mut *state;
        self.btw
            .borrow_mut()
            .request(desktop, snapshot, *agent, opening)
            .map_err(|error| Error::InvalidTransition(error.to_string()))?;
        if opening {
            reply.command = None;
        }
        Ok(())
    }
    fn sync_btw(&self) -> Result<()> {
        self.reap_btw()?;
        let mut state = self.state.borrow_mut();
        let Ui {
            desktop, snapshot, ..
        } = &mut *state;
        self.btw
            .borrow_mut()
            .sync(desktop, snapshot)
            .map_err(|error| Error::InvalidTransition(error.to_string()))
    }
    fn reap_btw(&self) -> Result<()> {
        let runs = self
            .btw
            .borrow_mut()
            .reap(&mut self.state.borrow_mut().desktop)
            .map_err(|e| Error::InvalidTransition(e.to_string()))?;
        for run in runs {
            self.queue_btw_close(run);
        }
        Ok(())
    }
    fn queue_btw_close(&self, run: magumu_session_api::Id) {
        self.state
            .borrow_mut()
            .pending_actions
            .push_back(InputReply {
                command: Some(Command::CloseBtw { run }),
                auto_assign: None,
                quitting: false,
            });
        self.terminal_changes
            .send_modify(|v| *v = v.wrapping_add(1));
    }
    pub(crate) fn take_btw_submission(
        &self,
        command: &Command,
    ) -> Option<super::btw_views::Submission> {
        let Command::StartBtw { agent, .. } = command else {
            return None;
        };
        self.btw.borrow_mut().take_submission(*agent)
    }
    pub(crate) fn btw_command_gate(&self) -> Rc<tokio::sync::Mutex<()>> {
        self.btw_commands.clone()
    }
    pub(crate) fn confirm_btw_submission(
        &self,
        submission: super::btw_views::Submission,
        run: magumu_session_api::Id,
    ) -> Option<magumu_session_api::Id> {
        if let Err(error) = self.reap_btw() {
            self.state
                .borrow_mut()
                .notify(crate::notifications::Level::Error, error.to_string());
        }
        let owner_matches = self
            .state
            .borrow()
            .snapshot
            .agents
            .get(&submission.owner.0)
            .is_some_and(|agent| agent.session == submission.owner.1);
        let close = if owner_matches {
            self.btw.borrow_mut().confirmed(submission, run)
        } else {
            Some(run)
        };
        if let Err(error) = self.sync_btw() {
            self.state
                .borrow_mut()
                .notify(crate::notifications::Level::Error, error.to_string());
        }
        close
    }
    pub(crate) fn is_quit_key(&self, key: KeyEvent) -> bool {
        crate::keys::safety(&self.state.borrow(), key)
            .is_some_and(|(action, _)| action == "ui.quit")
    }
    /// 退出通过已装配的受限控制能力执行，可取消输入发现等待。
    /// core 继续校验该能力的当前授权。
    pub(crate) async fn dispatch_quit(
        &self,
        key: KeyEvent,
    ) -> Result<InputReply> {
        debug_assert_eq!(std::thread::current().id(), self.owner_thread);
        if !self.is_quit_key(key) {
            return Err(Error::InvalidTransition("退出键位已更新".into()));
        }
        let control = self.services.borrow().control.clone();
        control
            .dispatch(InputAction::Key(key))
            .await
            .map_err(bridge)?
    }
    /// 订阅合并失效通知；通知版本不是业务Snapshot.sequence
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.clone()
    }
    /// 通过受限控制面读取布局/内容快照，不在公开Desktop能力中暴露
    pub async fn inspect(&self) -> Result<super::DesktopSnapshot> {
        self.refresh_services(false).await?;
        let control = self.services.borrow().control.clone();
        control.snapshot().await.map_err(bridge)
    }
    async fn refresh_services(&self, force: bool) -> Result<()> {
        // 克隆会话共用刷新锁，旧Scope真实排空前禁止下一次派发越过。
        let _refresh = self.refresh.lock().await;
        self.drain_retiring_services().await?;
        let app = self.application();
        let revoked = matches!(
            self.services.borrow().control_object.check_grants(),
            Err(composition_compat::Error::CapabilityRevoked)
        );
        if !self.services.borrow_mut().begin_refresh(force, revoked) {
            return Ok(());
        }
        if revoked {
            app.recover_revoked_authority("desktop", super::control::INTERFACE)
                .await
                .map_err(bridge)?;
        }
        let providers = (
            app.provider(INPUT).await.map_err(bridge)?,
            app.provider(super::control::INTERFACE)
                .await
                .map_err(bridge)?,
        );
        if self.services.borrow().providers == providers {
            self.services.borrow_mut().refresh_pending = false;
            return Ok(());
        }
        let scope = app
            .scope_in(
                &self.root.context(),
                "tui.terminal.rebind",
                vec![INPUT.into(), super::control::INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let input = super::input::InputServiceClient::new(
            scope.require(INPUT).await.map_err(bridge)?,
            scope.context(),
        )
        .map_err(bridge)?;
        let control_object = scope
            .require(super::control::INTERFACE)
            .await
            .map_err(bridge)?;
        let control = super::control::ControlClient::new(
            control_object.clone(),
            scope.context(),
        )
        .map_err(bridge)?;
        // 先释放共享表的借用，再替换；所有Session克隆共用此状态。
        let (discovery, mut retiring, previous, native_providers) = {
            let services = self.services.borrow();
            (
                services.discovery.clone(),
                services.retiring.clone(),
                services.scope.clone(),
                services.native_providers,
            )
        };
        retiring.push(previous);
        self.services.replace(DesktopServices {
            native_providers,
            discovery,
            refresh_pending: true,
            retiring,
            scope,
            input,
            control,
            control_object,
            providers,
        });
        self.drain_retiring_services().await?;
        self.services.borrow_mut().refresh_pending = false;
        Ok(())
    }
    async fn drain_retiring_services(&self) -> Result<()> {
        loop {
            let next = self.services.borrow().retiring.first().cloned();
            let Some(scope) = next else {
                return Ok(());
            };
            // 原项留在共享表，取消观察或清理失败后由下一克隆继续等待。
            self.services.borrow_mut().refresh_pending = true;
            scope.close().await.map_err(bridge)?;
            self.services.borrow_mut().retiring.remove(0);
        }
    }
    /// 同步只读绘制已准备单元格，不发现服务、解析内容或等待后台任务
    pub fn draw(&self, frame: &mut Frame) {
        debug_assert_eq!(std::thread::current().id(), self.owner_thread);
        crate::render::render(frame, &self.state.borrow());
    }
    /// 当前业务快照是否有agent关联任务；不表示后台UI准备任务是否空闲
    pub fn running(&self) -> bool {
        self.state
            .borrow()
            .snapshot
            .agents
            .values()
            .any(|agent| agent.current.is_some())
    }
    pub(crate) fn expire_input(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let hint_changed = state.which_key_enabled()
            && state.which_key.window.is_none()
            && state.keymaps.hint_due(
                &state.input_state,
                state.keymaps.config.which_key.unwrap_or_default().delay_ms,
            );
        let Ui {
            keymaps,
            input_state,
            ..
        } = &mut *state;
        keymaps.expire(input_state) || hint_changed
    }
    pub(crate) fn poll_notifications(&self) -> bool {
        self.state.borrow_mut().poll_notifications()
    }
    /// 消费布局计算池 Busy 留下的重试请求，由心跳重新调度 Prepare。
    pub(crate) fn take_layout_retry(&self) -> bool {
        std::mem::take(&mut self.state.borrow_mut().layout_retry_pending)
    }
    /// 将宿主命令失败投影到统一提醒，原错误仍由调用者返回。
    pub fn notify_action_failure(
        &self,
        action: &str,
        error: &magumu_session_api::Error,
    ) {
        self.state.borrow_mut().notify_action_failure(action, error);
        self.state
            .borrow()
            .viewport_changes
            .send_modify(|revision| {
                *revision = revision.wrapping_add(1);
            });
    }
    /// 服务发现等待期间，宿主状态提示仍可同步更新。
    pub(crate) fn input_notice(
        &self,
        level: crate::notifications::Level,
        message: String,
    ) {
        self.state.borrow_mut().notify(level, message);
        self.state
            .borrow()
            .viewport_changes
            .send_modify(|revision| {
                *revision = revision.wrapping_add(1);
            });
    }
    /// 当前已应用业务快照/增量的sequence
    pub fn sequence(&self) -> u64 {
        self.state.borrow().snapshot.sequence
    }
    pub(crate) fn content_generation(&self) -> u64 {
        self.state.borrow().content_generation
    }
    pub(crate) fn input_timer_active(&self) -> bool {
        let state = self.state.borrow();
        state.keymaps.expiry_timer_active(&state.input_state)
            || state.which_key_timer_active()
    }
    pub(crate) fn scroll_active(&self) -> bool {
        !self.state.borrow().scroll_motions.is_empty()
    }
    pub(crate) fn feedback_active(&self) -> bool {
        crate::feedback::active(&self.state.borrow())
    }
    pub(crate) fn advance_feedback(&self, now: std::time::Instant) -> bool {
        let mut state = self.state.borrow_mut();
        let active = crate::feedback::active(&state);
        state.feedback_clock.advance(now) && active
    }
    pub(crate) fn subscribe_viewport(
        &self,
    ) -> tokio::sync::watch::Receiver<u64> {
        self.state.borrow().viewport_changes.subscribe()
    }
    /// 原生输入图稳定时，识别没有接收者的无按键移动。
    pub(crate) fn ignores_mouse_motion(&self, route_stable: bool) -> bool {
        let services = self.services.borrow();
        if services.refresh_pending
            || !matches!(services.discovery.has_changed(), Ok(false))
            || services.providers != services.native_providers
        {
            return false;
        }
        let state = self.state.borrow();
        state.embedded_terminal.client.is_none()
            || (route_stable
                && crate::embedded_terminal::focused(&state).is_none())
    }
    pub(crate) fn wheel_viewport_only(&self, x: u16, y: u16) -> bool {
        self.state.borrow().wheel_viewport_only(x, y)
    }
    /// 以宿主单调时钟推进窗口滚动；返回是否需要准备新的整行画面。
    /// 此入口仅更新本地视口，后续Prepare或生产帧循环负责提交单元格。
    pub fn advance_scroll(&self, now: std::time::Instant) -> bool {
        self.state.borrow_mut().advance_scroll(now)
    }
    /// 只重绘已缓存正文；动画不会重新请求内容组件或解析历史。
    pub(crate) async fn prepare_scroll(&self) -> Result<()> {
        super::history_pages::schedule(
            &self.application(),
            &self.root.context(),
            &self.state,
            &self.terminal_changes,
        );
        let area = self.state.borrow().last_area;
        crate::render::scene_jobs::prepare(
            &self.application().compute(),
            &self.state,
            area,
        )
        .await?;
        crate::render::finish_prepare(&mut self.state.borrow_mut(), area);
        Ok(())
    }
    /// 取出异步动作已完成的业务提交结果；宿主应在subscribe通知后排空
    pub fn take_action_reply(&self) -> Option<InputReply> {
        let mut reply = self.state.borrow_mut().pending_actions.pop_front()?;
        if let Err(error) = self.route_btw_reply(&mut reply) {
            self.state
                .borrow_mut()
                .notify(crate::notifications::Level::Error, error.to_string());
            reply.command = None;
        }
        Some(reply)
    }
    /// 依次关闭服务Scope和UI根Scope，排空其受管资源；不关闭共享agent运行时
    pub async fn close(self) -> Result<()> {
        super::history_pages::drain(&self.state).await;
        let notifications = self.state.borrow_mut().notifications.shutdown();
        notifications.await;
        self.configure_terminal(Default::default()).await?;
        super::completion::drain(&self.state).await?;
        super::argument_completion::drain(&self.state).await?;
        let _refresh = self.refresh.lock().await;
        self.drain_retiring_services().await?;
        let scope = self.services.borrow().scope.clone();
        scope.close().await.map_err(bridge)?;
        let result = self.root.close().await.map_err(bridge);
        crate::render::markdown::release_owner(
            self.state.borrow().diagram_cache_owner,
        );
        result
    }
    pub(crate) fn state(&self) -> Rc<RefCell<Ui>> {
        self.state.clone()
    }
    pub(crate) fn root_context(&self) -> composition_compat::GuestContext {
        self.root.context()
    }
}
pub(super) fn touch(changes: &tokio::sync::watch::Sender<u64>) {
    changes.send_modify(|revision| *revision = revision.saturating_add(1));
}
pub(crate) fn dispatch(ui: &mut Ui, action: InputAction) -> Result<InputReply> {
    let mut command = None;
    match action {
        InputAction::Key(key) => command = key_action(ui, key)?,
        InputAction::Paste(text) => {
            if crate::vim::enabled(ui) {
                crate::vim::paste(ui, &text);
                return Ok(InputReply {
                    command: None,
                    auto_assign: None,
                    quitting: ui.quitting,
                });
            }
            let action = match ui.keymaps.input(&ui.active_mode()) {
                crate::keymap::InputBehavior::Text => Some("edit.insert"),
                crate::keymap::InputBehavior::Palette => {
                    Some(match ui.active_mode().as_str() {
                        "keymap" => "keymap.insert",
                        "buffers" => "buffers.insert",
                        _ => "palette.insert",
                    })
                }
                crate::keymap::InputBehavior::Ignore => None,
            };
            if let Some(action) = action {
                let _ = crate::actions::execute(
                    ui,
                    action,
                    &serde_json::json!({"text":text}),
                )?;
            } else {
                ui.notify(
                    crate::notifications::Level::Warning,
                    "当前Mode不接受文本粘贴",
                );
            }
        }
        InputAction::Mouse(event) => match event.kind {
            MouseEventKind::Down(MouseButton::Left)
                if ui.notification_click(event.column, event.row) => {}
            _ if event
                .modifiers
                .contains(crossterm::event::KeyModifiers::SHIFT) => {}
            _ if crate::workspace::selection::mouse(ui, event) => {}
            MouseEventKind::Down(MouseButton::Left) => {
                ui.click(event.column, event.row)?
            }
            MouseEventKind::ScrollUp => {
                ui.scroll_at(event.column, event.row, -3)
            }
            MouseEventKind::ScrollDown => {
                ui.scroll_at(event.column, event.row, 3)
            }
            _ => {}
        },
        InputAction::Snapshot(snapshot) => ui.update(*snapshot),
        InputAction::TextDeltas(events) => {
            super::stream_events::apply(ui, events)?
        }
        InputAction::Prepare { width, height } => {
            ui.poll_notifications();
            crate::render::prepare(ui, Rect::new(0, 0, width, height))
        }
        InputAction::Notice(message) => {
            ui.notify(crate::notifications::Level::Info, message);
        }
        InputAction::State => {}
        InputAction::ConfigureKeymap(config) => {
            ui.configure_keymap(config)?;
        }
        InputAction::Invoke { action, args } => {
            match crate::actions::execute(ui, &action, &args)? {
                crate::actions::Outcome::Done(value) => {
                    command = value.map(|value| *value);
                }
                crate::actions::Outcome::Submit(text) => {
                    command = ui.command(text)?
                }
                crate::actions::Outcome::Complete => {}
                crate::actions::Outcome::AcceptCandidate => {
                    return Err(magumu_session_api::Error::InvalidTransition(
                        "异步候选需通过DesktopSession接受".into(),
                    ));
                }
            }
        }
    }
    let auto_assign = if ui.auto_assign
        && matches!(
            command,
            Some(
                Command::CreateTask { .. }
                    | Command::CreateTaskWithContent { .. }
            )
        ) {
        ui.agent().map(|agent| agent.id)
    } else {
        None
    };
    Ok(InputReply {
        command,
        auto_assign,
        quitting: ui.quitting,
    })
}

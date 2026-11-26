//! LocalSet上的会话装配与输入入口；Ui只在同步区段借用，绘制只读已准备画面
use crate::{Bindings, Ui, key_action};
use composition_compat::Contract;
use composition_host::Scope;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use next_agent::{Client, Command, Error, Result, Snapshot};
use ratatui::{Frame, layout::Rect};
use std::{cell::RefCell, rc::Rc};

const INPUT: &str = "ui.input/v2";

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
    TextDeltas(Vec<next_agent::Event>),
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
    pub auto_assign: Option<next_agent::Id>,
    /// UI请求退出；是否关闭agent由外层宿主决定
    pub quitting: bool,
}
/// Desktop唯一可变状态位于原生服务中；终端只持只读绘制视图
#[derive(Clone)]
pub struct DesktopSession {
    changed: tokio::sync::watch::Receiver<u64>,
    state: Rc<RefCell<Ui>>,
    services: Rc<RefCell<DesktopServices>>,
    root: Scope,
}
struct DesktopServices {
    scope: Scope,
    input: super::input::InputServiceClient,
    control: super::control::ControlClient,
    control_object: composition_compat::Object,
    providers: (
        Option<composition_core::BindingId>,
        Option<composition_core::BindingId>,
    ),
}
impl DesktopSession {
    /// 可信宿主装配入口，不在公开Desktop契约中导出主题控制能力
    pub fn appearance(&self) -> Option<super::appearance::Appearance> {
        self.state.borrow().appearance.clone()
    }
    /// 仅供可信原生宿主装配后代，不在跨语言Desktop契约中导出
    pub fn owner_context(&self) -> composition_compat::GuestContext {
        self.root.context()
    }
    pub(crate) fn application(&self) -> next_agent::Application {
        self.root.application()
    }
    /// 在Client的Application内装配UI及子作用域，等待agent初始快照后才安装
    ///
    /// 仅在LocalSet调用；组件调用错误转Protocol，键位错误保持Configuration
    pub async fn mount(client: &Client, bindings: Bindings) -> Result<Self> {
        // 首次调用先等待agent装配完成，不能在宿主根尚未创建时提前申请UI作用域
        let snapshot = client.snapshot().await?;
        let application = client.application();
        let (changes, changed) = tokio::sync::watch::channel(0_u64);
        let root = application
            .scope("ui.session", vec![])
            .await
            .map_err(bridge)?;
        let state = Rc::new(RefCell::new(Ui::empty(snapshot)));
        let appearance = super::appearance::install(&application, &root.context(), changes.clone())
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
        super::desktop_service::install(
            &application,
            &root.context(),
            state.clone(),
            changes.clone(),
        )
        .await
        .map_err(bridge)?;
        super::content::install(&application, &root.context(), state.clone()).await?;
        super::command_registry::install(&application, &root.context(), changes.clone()).await?;
        super::builtin_commands::install(&application, &root.context()).await?;
        crate::diagram::install_commands(
            &application,
            &root.context(),
            state.clone(),
            changes.clone(),
        )
        .await
        .map_err(bridge)?;
        super::workspace::install(&application, &root.context()).await?;
        super::editor::install(&application, &root.context(), state.clone()).await?;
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
        let action_directory = state.borrow().action_directory.clone();
        super::action_registry::install(&application, &root.context(), action_directory).await?;
        let keymap_directory = state.borrow().keymap_directory.clone();
        super::keymap::install(&application, &root.context(), keymap_directory).await?;
        super::tool_presenters::install(
            &application,
            &root.context(),
            state.clone(),
            changes.clone(),
        )
        .await?;
        super::input::install(&application, &root.context(), bindings).await?;

        // 所有装配完成后冻结初始提供者，避免首轮监视被误判成替换并撤销长历史准备
        let diagram_provider = application
            .provider(crate::diagram::INTERFACE)
            .await
            .map_err(bridge)?;
        state.borrow_mut().diagram_provider = diagram_provider;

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
            super::input::InputServiceClient::new(input, scope.context()).map_err(bridge)?;
        let control = scope
            .require(super::control::INTERFACE)
            .await
            .map_err(bridge)?;
        let control_object = control.clone();
        let control =
            super::control::ControlClient::new(control, scope.context()).map_err(bridge)?;
        Ok(Self {
            changed,
            state,
            services: Rc::new(RefCell::new(DesktopServices {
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
            root,
        })
    }
    /// 经当前输入服务处理事件；StaleActivation/TargetChanged时刷新门面后重试一次
    ///
    /// 不跨await持Ui或服务表借用，其他错误原样转交为业务/Protocol错误
    pub async fn dispatch(&self, action: InputAction) -> Result<InputReply> {
        self.refresh_services().await?;
        let input = self.services.borrow().input.clone();
        match input.dispatch(action.clone()).await {
            Err(composition_compat::Error::Core(
                composition_core::Error::StaleActivation | composition_core::Error::TargetChanged,
            )) => {
                self.refresh_services().await?;
                let input = self.services.borrow().input.clone();
                input.dispatch(action).await.map_err(bridge)?
            }
            result => result.map_err(bridge)?,
        }
    }
    /// 订阅合并失效通知；通知版本不是业务Snapshot.sequence
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.clone()
    }
    /// 通过受限控制面读取布局/内容快照，不在公开Desktop能力中暴露
    pub async fn inspect(&self) -> Result<super::DesktopSnapshot> {
        self.refresh_services().await?;
        let control = self.services.borrow().control.clone();
        control.snapshot().await.map_err(bridge)
    }
    async fn refresh_services(&self) -> Result<()> {
        let app = self.application();
        let revoked = matches!(
            self.services.borrow().control_object.check_grants(),
            Err(composition_compat::Error::CapabilityRevoked)
        );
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
        let control = super::control::ControlClient::new(control_object.clone(), scope.context())
            .map_err(bridge)?;
        let old = self.services.replace(DesktopServices {
            scope,
            input,
            control,
            control_object,
            providers,
        });
        old.scope.close().await.map_err(bridge)
    }
    /// 同步只读绘制已准备单元格，不发现服务、解析内容或等待后台任务
    pub fn draw(&self, frame: &mut Frame) {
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
        let Ui {
            keymaps,
            input_state,
            ..
        } = &mut *state;
        keymaps.expire(input_state)
    }
    /// 当前已应用业务快照/增量的sequence
    pub fn sequence(&self) -> u64 {
        self.state.borrow().snapshot.sequence
    }
    /// 取出异步动作已完成的业务提交结果；宿主应在subscribe通知后排空
    pub fn take_action_reply(&self) -> Option<InputReply> {
        self.state.borrow_mut().pending_actions.pop_front()
    }
    /// 依次关闭服务Scope和UI根Scope，排空其受管资源；不关闭共享agent运行时
    pub async fn close(self) -> Result<()> {
        super::argument_completion::drain(&self.state).await?;
        let scope = self.services.borrow().scope.clone();
        scope.close().await.map_err(bridge)?;
        self.root.close().await.map_err(bridge)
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
pub(super) fn dispatch(
    ui: &mut Ui,
    bindings: &Bindings,
    action: InputAction,
) -> Result<InputReply> {
    let mut command = None;
    match action {
        InputAction::Key(key) => command = key_action(ui, bindings.map(key))?,
        InputAction::Paste(text) => {
            let action = match ui.keymaps.input(&ui.active_mode()) {
                crate::keymap::InputBehavior::Text => Some("edit.insert"),
                crate::keymap::InputBehavior::Palette => Some("palette.insert"),
                crate::keymap::InputBehavior::Ignore => None,
            };
            if let Some(action) = action {
                let _ = crate::actions::execute(ui, action, &serde_json::json!({"text":text}))?;
            } else {
                ui.message = "当前Mode不接受文本粘贴".into();
            }
        }
        InputAction::Mouse(event) => match event.kind {
            MouseEventKind::Down(MouseButton::Left) => ui.click(event.column, event.row)?,
            MouseEventKind::ScrollUp => ui.scroll_at(event.column, event.row, -3),
            MouseEventKind::ScrollDown => ui.scroll_at(event.column, event.row, 3),
            _ => {}
        },
        InputAction::Snapshot(snapshot) => ui.update(*snapshot),
        InputAction::TextDeltas(events) => {
            let mut sequence = ui.snapshot.sequence;
            for event in &events {
                if event.sequence <= sequence {
                    continue;
                }
                if event.sequence != sequence.saturating_add(1)
                    || !matches!(
                        &event.kind,
                        next_agent::EventKind::TextDelta { run, .. }
                            if ui.snapshot.runs.contains_key(run)
                    )
                {
                    return Err(Error::Conflict {
                        expected: sequence.saturating_add(1),
                        actual: event.sequence,
                    });
                }
                sequence = event.sequence;
            }
            let mut affected = std::collections::BTreeSet::new();
            for event in events {
                if event.sequence <= ui.snapshot.sequence {
                    continue;
                }
                if let next_agent::EventKind::TextDelta { run, text } = event.kind {
                    let run = ui.snapshot.runs.get_mut(&run).unwrap();
                    run.text.push_str(&text);
                    affected.insert(run.agent);
                    ui.snapshot.sequence = event.sequence;
                }
            }
            let previous_generation = ui.content_generation;
            ui.content_generation = ui.content_generation.wrapping_add(1);
            for (buffer, (generation, _, _)) in &mut ui.projection_cache {
                if let Some(buffer) = ui.desktop.buffer(*buffer)
                    && *generation == previous_generation
                    && buffer.content.kind != crate::BufferKind::Header
                    && !(buffer.content.kind == crate::BufferKind::Conversation
                        && buffer
                            .content
                            .agent
                            .is_some_and(|agent| affected.contains(&agent)))
                {
                    *generation = ui.content_generation;
                }
            }
        }
        InputAction::Prepare { width, height } => {
            crate::render::prepare(ui, Rect::new(0, 0, width, height))
        }
        InputAction::Notice(message) => ui.message = message,
        InputAction::State => {}
        InputAction::ConfigureKeymap(config) => {
            ui.configure_keymap(config)?;
        }
        InputAction::Invoke { action, args } => {
            match crate::actions::execute(ui, &action, &args)? {
                crate::actions::Outcome::Done(value) => command = value,
                crate::actions::Outcome::Submit(text) => command = ui.command(text)?,
                crate::actions::Outcome::Complete => {}
                crate::actions::Outcome::AcceptCandidate => {
                    return Err(next_agent::Error::InvalidTransition(
                        "异步候选需通过DesktopSession接受".into(),
                    ));
                }
            }
        }
    }
    let auto_assign = if ui.auto_assign
        && matches!(
            command,
            Some(Command::CreateTask { .. } | Command::CreateTaskWithContent { .. })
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

use crate::{Bindings, Ui, key_action};
use composition_compat::Contract;
use composition_host::Scope;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use next_agent::{Client, Command, Error, Result, Snapshot};
use ratatui::{Frame, layout::Rect};
use std::{cell::RefCell, rc::Rc};

const INPUT: &str = "ui.input/v2";

pub fn desktop_contract() -> Contract {
    super::desktop_service::contract()
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("界面组件调用失败：{error}"))
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum InputAction {
    Invoke {
        action: String,
        args: serde_json::Value,
    },
    ConfigureKeymap(crate::keymap::Config),
    Key(KeyEvent),
    Paste(String),
    Mouse(MouseEvent),
    Snapshot(Box<Snapshot>),
    TextDeltas(Vec<next_agent::Event>),
    Prepare {
        width: u16,
        height: u16,
    },
    Notice(String),
    State,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.input.reply", version = 2)]
pub struct InputReply {
    pub command: Option<Command>,
    pub auto_assign: Option<next_agent::Id>,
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
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.clone()
    }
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
    pub fn draw(&self, frame: &mut Frame) {
        crate::render::render(frame, &self.state.borrow());
    }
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
    pub fn sequence(&self) -> u64 {
        self.state.borrow().snapshot.sequence
    }
    /// 取出异步动作已完成的业务提交结果；宿主应在subscribe通知后排空
    pub fn take_action_reply(&self) -> Option<InputReply> {
        self.state.borrow_mut().pending_actions.pop_front()
    }
    pub async fn close(self) -> Result<()> {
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
                    || !matches!(&event.kind,next_agent::EventKind::TextDelta{run,..}if ui.snapshot.runs.contains_key(run))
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
            }
        }
    }
    let auto_assign = if ui.auto_assign && matches!(command, Some(Command::CreateTask { .. })) {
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

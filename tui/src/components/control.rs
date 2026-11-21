//! Desktop的受限写接口，与公开Buffer接口属于同一个core组件
//!
//! 本地按键先解析语义动作，再按能力派发；公开扩展不能伪造受限业务命令。
//! RefCell借用只覆盖同步状态访问，等待组件前必须释放，避免回调重入借用冲突
use super::desktop::{InputAction, InputReply};
use crate::{Bindings, Ui, View};
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, LocalExecutor, Method, Object, Shape,
    Value as Wire,
};
use next_agent::{Application, Error};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::sync::watch;
pub(super) const INTERFACE: &str = "ui.desktop_control/v1";
pub(super) fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: "desktop_control".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "commands_dirty".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "completion_offline".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "commands_changed".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
            (
                "dispatch".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
            (
                "command".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
            (
                "initialize".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "select".into(),
                Method {
                    arguments: vec![Shape::Integer {
                        signed: false,
                        bits: 8,
                    }],
                    output: Shape::Null,
                },
            ),
        ]),
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CommandInput {
    pub buffer: Option<u64>,
    pub text: String,
    pub window: Option<u64>,
    pub agent: Option<next_agent::Id>,
}
pub(super) struct Control {
    pub application: Application,
    pub root: GuestContext,
    pub state: Rc<RefCell<Ui>>,
    pub changes: watch::Sender<u64>,
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
impl Control {
    async fn key(&self, key: crossterm::event::KeyEvent) -> next_agent::Result<InputReply> {
        let plan = crate::keys::resolve(&mut self.state.borrow_mut(), key);
        let Some((action, args)) = plan else {
            return Ok(reply(&self.state.borrow(), None));
        };
        if action == "ui.cancel" {
            let ui = self.state.borrow();
            if !ui.focused_editable()
                || ui
                    .desktop
                    .focused()
                    .and_then(|id| ui.desktop.window(id))
                    .and_then(|window| ui.desktop.buffer(window.buffer))
                    .and_then(|buffer| buffer.content.pane.as_ref())
                    .is_none_or(|pane| pane.editor.text.is_empty())
            {
                let suffix = format!(":{:?}", ui.desktop.focused());
                let directory = ui.action_directory.clone();
                let mut tasks = directory.tasks.borrow_mut();
                let mut cancelled = false;
                for (key, task) in tasks.iter() {
                    if key.ends_with(&suffix) && !task.is_finished() {
                        task.abort();
                        cancelled = true;
                    }
                }
                tasks.retain(|_, task| !task.is_finished());
                if cancelled {
                    drop(tasks);
                    drop(ui);
                    let mut ui = self.state.borrow_mut();
                    ui.message = "已取消动作等待；已开始的操作按调用租约收尾".into();
                    return Ok(reply(&ui, None));
                }
            }
        }
        if action.starts_with("edit.") && self.state.borrow().external_editor {
            return super::editor::legacy_key(
                &self.application,
                &self.root,
                &self.state,
                super::editor::legacy_event(&action, &args, key)?,
            )
            .await;
        }
        if action == "edit.submit" {
            let outcome = crate::actions::execute(&mut self.state.borrow_mut(), &action, &args)?;
            return match outcome {
                crate::actions::Outcome::Submit(text) => {
                    if let Some(name) = text
                        .split_whitespace()
                        .next()
                        .filter(|name| name.starts_with('/'))
                    {
                        super::action_dispatch::schedule(
                            &self.application,
                            &self.root,
                            &self.state,
                            &self.changes,
                            format!("command:{name}"),
                            serde_json::json!({"text":text}),
                        )
                    } else {
                        execute_text(&self.application, &self.root, &self.state, text).await
                    }
                }
                crate::actions::Outcome::Done(command) => Ok(reply(&self.state.borrow(), command)),
                _ => Err(Error::InvalidTransition("无效提交动作".into())),
            };
        }
        if action.starts_with("command:") {
            return super::action_dispatch::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
                action,
                args,
            );
        }
        if self
            .state
            .borrow()
            .action_directory
            .entries
            .borrow()
            .contains_key(super::action_registry::reference(&action).0)
        {
            return super::action_dispatch::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
                action,
                args,
            );
        }
        super::action_dispatch::invoke(&self.application, &self.root, &self.state, &action, args)
            .await
    }
    pub fn export(
        self,
        owner: GuestContext,
        executor: &LocalExecutor,
    ) -> composition_compat::Result<Object> {
        let control = Rc::new(self);
        Object::export(
            executor,
            owner,
            contract(),
            move |caller, method, mut args| {
                let control = control.clone();
                Box::pin(async move {
                    if method == "commands_dirty" {
                        control.state.borrow_mut().commands_dirty = true;
                        return Ok(Effect::read(Wire::Null));
                    }
                    if method == "snapshot" {
                        return Ok(Effect::read(Wire::String(
                            serde_json::to_string(&super::snapshot::capture(
                                &control.state.borrow(),
                            ))
                            .map_err(foreign)?,
                        )));
                    }
                    if method == "completion_offline" {
                        let mut state = control.state.borrow_mut();
                        if state.completion_owner == Some(caller.identity()) {
                            state.completion_owner = None;
                            super::completion::empty(&mut state, Some("候选提供者离线"));
                            super::desktop::touch(&control.changes);
                        }
                        return Ok(Effect::read(Wire::Null));
                    }
                    if method == "commands_changed" {
                        let Wire::String(input) = args.remove(0) else {
                            unreachable!()
                        };
                        let (name, generation): (String, u64) =
                            serde_json::from_str(&input).map_err(foreign)?;
                        let mut state = control.state.borrow_mut();
                        state.commands_dirty = true;
                        let commands = state
                            .commands
                            .iter()
                            .filter(|command| {
                                command.name != name || command.generation != generation
                            })
                            .cloned()
                            .collect();
                        state.set_commands(commands);
                        state.sync_candidates();
                        super::desktop::touch(&control.changes);
                        return Ok(Effect::read(Wire::Null));
                    }
                    if method == "initialize" {
                        let mut state = control.state.borrow_mut();
                        if state.defaults.is_empty() {
                            state.initialize_workspace();
                            super::desktop::touch(&control.changes);
                        }
                        return Ok(Effect::read(Wire::Null));
                    }
                    if method == "select" {
                        let Wire::Unsigned(index) = args.remove(0) else {
                            unreachable!()
                        };
                        let view = match index {
                            0 => View::Agents,
                            1 => View::Tasks,
                            2 => View::Inbox,
                            3 => View::Components,
                            _ => return Err(foreign("默认视图索引必须为0..3")),
                        };
                        control
                            .state
                            .borrow_mut()
                            .select_view(view)
                            .map_err(foreign)?;
                        super::desktop::touch(&control.changes);
                        return Ok(Effect::read(Wire::Null));
                    }
                    let Wire::String(input) = args.remove(0) else {
                        unreachable!()
                    };
                    let output = if method == "command" {
                        let request: CommandInput =
                            serde_json::from_str(&input).map_err(foreign)?;
                        let mut state = control.state.borrow_mut();
                        if state.desktop.focused().map(|id| id.0) != request.window
                            || state
                                .desktop
                                .focused()
                                .and_then(|id| state.desktop.window(id))
                                .map(|window| window.buffer.0)
                                != request.buffer
                            || state.agent().map(|agent| agent.id) != request.agent
                        {
                            Err(Error::InvalidTransition(
                                "命令目标窗口已变化，内容保留在输入历史".into(),
                            ))
                        } else {
                            let command = state.command(request.text);
                            command.map(|command| reply(&state, command))
                        }
                    } else {
                        let input: InputAction = if input.len() > 65_536 {
                            tokio::task::spawn_blocking(move || serde_json::from_str(&input))
                                .await
                                .map_err(foreign)?
                                .map_err(foreign)?
                        } else {
                            serde_json::from_str(&input).map_err(foreign)?
                        };
                        let safety = if let InputAction::Key(key) = &input {
                            crate::keys::safety(&control.state.borrow(), *key).map(|_| *key)
                        } else {
                            None
                        };
                        if let Some(key) = safety {
                            let response = control.key(key).await;
                            super::desktop::touch(&control.changes);
                            return Ok(Effect::read(Wire::String(
                                serde_json::to_string(&response).map_err(foreign)?,
                            )));
                        }
                        let notify =
                            !matches!(input, InputAction::Prepare { .. } | InputAction::State);
                        let refresh_catalogue = control.state.borrow().commands_dirty;
                        if refresh_catalogue {
                            control.state.borrow_mut().commands_dirty = false;
                            let catalogue = if control
                                .application
                                .provider(super::command_registry::INTERFACE)
                                .await?
                                .is_some()
                            {
                                super::command_registry::snapshot(
                                    &control.application,
                                    &control.root,
                                )
                                .await
                            } else {
                                Err(Error::Unknown("命令目录离线".into()))
                            };
                            match catalogue {
                                Ok(catalogue) => control.state.borrow_mut().set_commands(catalogue),
                                Err(error) => {
                                    let mut state = control.state.borrow_mut();
                                    state.set_commands(vec![]);
                                    state.message = error.to_string();
                                    state.sync_candidates();
                                }
                            }
                        }
                        if matches!(
                            input,
                            InputAction::Key(_)
                                | InputAction::Prepare { .. }
                                | InputAction::Mouse(_)
                        ) {
                            super::completion::refresh(
                                &control.application,
                                &control.root,
                                &control.state,
                            )
                            .await
                            .map_err(foreign)?;
                        }
                        let output = match input {
                            InputAction::Invoke { action, args } => {
                                super::action_dispatch::invoke(
                                    &control.application,
                                    &control.root,
                                    &control.state,
                                    &action,
                                    args,
                                )
                                .await
                            }
                            InputAction::Prepare { width, height } => super::content::prepare(
                                &control.application,
                                &control.root,
                                &control.state,
                                &control.changes,
                                width,
                                height,
                            )
                            .await
                            .map(|_| reply(&control.state.borrow(), None)),
                            InputAction::Key(key) => control.key(key).await,
                            InputAction::Mouse(event) => mouse(&control, event),
                            input => super::desktop::dispatch(
                                &mut control.state.borrow_mut(),
                                &Bindings::default(),
                                input,
                            ),
                        };
                        if notify {
                            super::desktop::touch(&control.changes);
                        }
                        output
                    };
                    Ok(Effect::read(Wire::String(
                        serde_json::to_string(&output).map_err(foreign)?,
                    )))
                })
            },
        )
    }
}
fn mouse(control: &Control, event: crossterm::event::MouseEvent) -> next_agent::Result<InputReply> {
    use crossterm::event::{MouseButton, MouseEventKind};
    let click = if event.kind == MouseEventKind::Down(MouseButton::Left) {
        super::scene_actions::hit(&control.state.borrow(), event.column, event.row)
    } else {
        None
    };
    let response = super::desktop::dispatch(
        &mut control.state.borrow_mut(),
        &Bindings::default(),
        InputAction::Mouse(event),
    )?;
    if let Some(click) = click {
        if !click.target.valid(&control.state.borrow()) {
            return Err(next_agent::Error::InvalidTransition(
                "节点目标已改变，未执行".into(),
            ));
        }
        return super::action_dispatch::schedule_node(
            &control.application,
            &control.root,
            &control.state,
            &control.changes,
            click,
        );
    }
    Ok(response)
}
pub(super) async fn execute_text(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    text: String,
) -> next_agent::Result<InputReply> {
    if let Some(name) = text
        .split_whitespace()
        .next()
        .filter(|name| name.starts_with('/'))
    {
        let action = format!("command:{name}");
        Box::pin(super::action_dispatch::invoke(
            application,
            root,
            state,
            &action,
            serde_json::json!({"text":text}),
        ))
        .await
    } else {
        let mut state = state.borrow_mut();
        let command = state.command(text)?;
        Ok(reply(&state, command))
    }
}
pub(super) async fn execute_command(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    text: String,
) -> next_agent::Result<InputReply> {
    if !text.trim_start().starts_with('/') {
        let mut state = state.borrow_mut();
        let command = state.command(text)?;
        return Ok(reply(&state, command));
    }
    let request = {
        let state = state.borrow();
        let name = text.split_whitespace().next().unwrap_or("");
        let command = state
            .commands
            .iter()
            .find(|spec| spec.name == name)
            .ok_or_else(|| Error::InvalidArguments(format!("命令不存在或已卸载：{name}")))?;
        let window = state.desktop.focused();
        super::command_registry::Invocation {
            text,
            generation: command.generation,
            window: window.map(|id| id.0),
            buffer: window
                .and_then(|id| state.desktop.window(id))
                .map(|window| window.buffer.0),
            agent: state.agent().map(|agent| agent.id),
        }
    };
    match super::command_registry::execute(application, root, request).await? {
        super::command_registry::Execution::Builtin(response) => Ok(response),
        super::command_registry::Execution::Notice(message) => {
            let mut state = state.borrow_mut();
            state.message = message;
            Ok(reply(&state, None))
        }
    }
}
pub(super) fn reply(state: &Ui, command: Option<next_agent::Command>) -> InputReply {
    let auto_assign =
        if state.auto_assign && matches!(command, Some(next_agent::Command::CreateTask { .. })) {
            state.agent().map(|agent| agent.id)
        } else {
            None
        };
    InputReply {
        command,
        auto_assign,
        quitting: state.quitting,
    }
}

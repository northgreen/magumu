//! 统一动作执行计划：本地语义操作不产生目录RPC，外部handler持有代次租约
//!
//! 异步派发固定原窗口、Buffer和注册代次，焦点改变不能把旧结果重定向到新目标。
//! 目录任务负责等待扩展，结果经Desktop检查后提交；取消等待不等于撤销已发生的外部操作
use super::{
    control::{execute_text, reply},
    desktop::InputReply,
};
use composition_compat::{GuestContext, Value};
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, rc::Rc};
pub(super) fn schedule(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    changes: &tokio::sync::watch::Sender<u64>,
    action: String,
    args: serde_json::Value,
) -> Result<InputReply> {
    enqueue(app, root, state, changes, action, args, None)
}
pub(super) fn schedule_node(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    changes: &tokio::sync::watch::Sender<u64>,
    click: super::scene_actions::Click,
) -> Result<InputReply> {
    let action = format!("{}@{}", click.action.id, click.action.version);
    enqueue(
        app,
        root,
        state,
        changes,
        action,
        click.action.arguments,
        Some(click.target),
    )
}
fn enqueue(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    changes: &tokio::sync::watch::Sender<u64>,
    action: String,
    args: serde_json::Value,
    target: Option<super::scene_actions::Target>,
) -> Result<InputReply> {
    let directory = state.borrow().action_directory.clone();
    let expected_command = action.strip_prefix("command:").and_then(|name| {
        state
            .borrow()
            .commands
            .iter()
            .find(|spec| spec.name == name)
            .map(|spec| spec.generation)
    });
    let input_generation = state.borrow().input_state.generation();
    let expected = directory
        .entries
        .borrow()
        .get(super::action_registry::reference(&action).0)
        .map(|entry| entry.owner.identity());
    let window = state.borrow().desktop.focused();
    let buffer = window.and_then(|id| {
        state
            .borrow()
            .desktop
            .window(id)
            .map(|window| window.buffer)
    });
    let key = format!("{action}:{window:?}");
    let operation_key = format!(
        "{}:{window:?}",
        super::action_registry::reference(&action).0
    );
    if directory.busy.borrow().contains(&operation_key) {
        return Err(Error::InvalidTransition("动作仍在收尾".into()));
    }
    if !directory.queued.borrow_mut().insert(key.clone()) {
        return Err(Error::InvalidTransition("动作正在执行".into()));
    }
    let queued = Busy {
        entries: directory.queued.clone(),
        key: key.clone(),
    };
    let (app, root, state, changes) = (app.clone(), root.clone(), state.clone(), changes.clone());
    state.borrow_mut().message = format!("动作运行中：{action}");
    let reply = reply(&state.borrow(), None);
    directory
        .tasks
        .borrow_mut()
        .retain(|_, task| !task.is_finished());
    directory.tasks.borrow_mut().insert(
        key,
        tokio::task::spawn_local(async move {
            let _queued = queued;
            let valid = {
                let ui = state.borrow();
                let command = action.strip_prefix("command:").and_then(|name| {
                    ui.commands
                        .iter()
                        .find(|spec| spec.name == name)
                        .map(|spec| spec.generation)
                });
                target.as_ref().is_none_or(|target| target.valid(&ui))
                    && command == expected_command
                    && ui
                        .action_directory
                        .entries
                        .borrow()
                        .get(super::action_registry::reference(&action).0)
                        .map(|entry| entry.owner.identity())
                        == expected
                    && ui.desktop.focused() == window
                    && window.and_then(|id| ui.desktop.window(id).map(|window| window.buffer))
                        == buffer
            };
            let result = if valid {
                invoke_with_target(&app, &root, &state, &action, args, target).await
            } else {
                Err(Error::InvalidTransition("动作目标已改变，未执行".into()))
            };
            if let Ok(response) = &result
                && (response.command.is_some() || response.quitting)
            {
                let mut ui = state.borrow_mut();
                if ui.pending_actions.len() < 64 {
                    ui.pending_actions.push_back(response.clone());
                } else {
                    ui.message = "待提交动作已达64项，结果未提交".into();
                }
            }
            if let Err(error) = result {
                let mut ui = state.borrow_mut();
                if ui.input_state.generation() == input_generation {
                    ui.input_state.cancel();
                }
                ui.message = error.to_string();
            }
            super::desktop::touch(&changes);
        }),
    );
    Ok(reply)
}
pub(super) async fn invoke(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    action: &str,
    args: serde_json::Value,
) -> Result<InputReply> {
    invoke_with_target(app, root, state, action, args, None).await
}
async fn invoke_with_target(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    action: &str,
    args: serde_json::Value,
    target: Option<super::scene_actions::Target>,
) -> Result<InputReply> {
    let (action, version) = super::action_registry::reference(action);
    if let Some(text) = action.strip_prefix("command:") {
        return super::control::execute_command(
            app,
            root,
            state,
            args.get("text")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "{text}{}",
                        args.get("tail")
                            .and_then(|value| value.as_str())
                            .map(|tail| format!(" {tail}"))
                            .unwrap_or_default()
                    )
                }),
        )
        .await;
    }
    let entry = state
        .borrow()
        .action_directory
        .entries
        .borrow()
        .get(action)
        .cloned();
    if let Some(entry) = entry {
        {
            let ui = state.borrow();
            let focused = ui
                .desktop
                .focused()
                .and_then(|id| ui.desktop.window(id))
                .and_then(|window| ui.desktop.buffer(window.buffer));
            if ui.desktop.modal().is_some()
                && focused
                    .is_none_or(|buffer| buffer.content.provider != Some(entry.owner.identity()))
            {
                return Err(Error::InvalidTransition("模态范围不允许此扩展动作".into()));
            }
        }
        if entry.descriptor.version != version {
            return Err(Error::InvalidTransition("Action公开版本不匹配".into()));
        }
        let descriptor = entry.descriptor.argument_contract();
        descriptor
            .check_arguments(
                "args",
                &[composition_compat::json_decode(&args.to_string())
                    .map_err(|error| Error::InvalidArguments(error.to_string()))?],
            )
            .map_err(|error| Error::InvalidArguments(error.to_string()))?;
        let request = {
            let state = state.borrow();
            let window = state.desktop.focused();
            super::action_registry::Invocation {
                node: target.as_ref().map(|target| target.event.clone()),
                action: action.into(),
                version: entry.descriptor.version,
                arguments: args,
                window: window.map(|id| id.0),
                buffer: window
                    .and_then(|id| state.desktop.window(id))
                    .map(|window| window.buffer.0),
                agent: state.agent().map(|agent| agent.id),
            }
        };
        let _pin = entry
            .owner
            .pin_live()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let input = serde_json::to_string(&request)?;
        let scope = app
            .scope_in(root, "ui.action.request", vec![])
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let valid = {
            let ui = state.borrow();
            target.as_ref().is_none_or(|target| target.valid(&ui))
                && ui.desktop.focused().map(|id| id.0) == request.window
                && ui
                    .desktop
                    .focused()
                    .and_then(|id| ui.desktop.window(id))
                    .map(|window| window.buffer.0)
                    == request.buffer
        };
        if !valid {
            scope
                .close()
                .await
                .map_err(|error| Error::Protocol(error.to_string()))?;
            return Err(Error::InvalidTransition("动作目标在执行前已改变".into()));
        }
        let result = scope
            .call(&entry.handler, "invoke", vec![Value::String(input)])
            .await;
        let cleanup = scope.close().await;
        let value = result.map_err(|error| Error::Protocol(error.to_string()))?;
        cleanup.map_err(|error| Error::Protocol(error.to_string()))?;
        let Value::String(message) = value else {
            return Err(Error::InvalidOutput("动作结果必须是提示文本".into()));
        };
        if message.len() > 16_384 {
            return Err(Error::InvalidOutput("动作提示超过16KiB".into()));
        }
        state.borrow_mut().message = message;
        return Ok(reply(&state.borrow(), None));
    }
    if version != 1 {
        return Err(Error::InvalidTransition("内置Action仅支持版本1".into()));
    }
    let result = crate::actions::execute(&mut state.borrow_mut(), action, &args);
    match result {
        Ok(crate::actions::Outcome::Done(command)) => Ok(reply(&state.borrow(), command)),
        Ok(crate::actions::Outcome::Submit(text)) => execute_text(app, root, state, text).await,
        Ok(crate::actions::Outcome::Complete) => {
            complete(app, root, state).await?;
            Ok(reply(&state.borrow(), None))
        }
        Err(error) => {
            state.borrow_mut().input_state.cancel();
            Err(error)
        }
    }
}
pub(super) struct Busy {
    pub entries: Rc<RefCell<std::collections::BTreeSet<String>>>,
    pub key: String,
}
impl Drop for Busy {
    fn drop(&mut self) {
        self.entries.borrow_mut().remove(&self.key);
    }
}
async fn complete(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
) -> Result<()> {
    let plan = {
        let mut state = state.borrow_mut();
        let text = state.pane().editor.text.clone();
        let Some(prefix) = text
            .split_whitespace()
            .last()
            .and_then(|word| word.strip_prefix('@'))
        else {
            return Ok(());
        };
        let Some(agent) = state.agent() else {
            return Ok(());
        };
        (
            text.clone(),
            prefix.to_owned(),
            agent.workspace.to_string_lossy().into_owned(),
            state.desktop.focused(),
        )
    };
    let scope = app
        .scope_in(
            root,
            "ui.file_completion",
            vec![next_agent::components::workspace::INTERFACE.into()],
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    let result = async {
        let workspace = scope
            .require(next_agent::components::workspace::INTERFACE)
            .await?;
        scope
            .call(
                &workspace,
                "complete",
                vec![Value::String(plan.2.clone()), Value::String(plan.1.clone())],
            )
            .await
    }
    .await;
    let cleanup = scope.close().await;
    let value = result.map_err(|error| Error::Protocol(error.to_string()))?;
    cleanup.map_err(|error| Error::Protocol(error.to_string()))?;
    let Value::String(output) = value else {
        return Err(Error::InvalidOutput("文件补全类型错误".into()));
    };
    if let Some(value) = serde_json::from_str::<Result<Option<String>>>(&output)?? {
        let mut state = state.borrow_mut();
        if state.desktop.focused() != plan.3 || state.pane().editor.text != plan.0 {
            return Err(Error::InvalidTransition("补全目标已改变".into()));
        }
        let before = state.edit_before();
        let cut = plan.0.len() - plan.1.len();
        state.pane().editor.text = format!("{}{}", &plan.0[..cut], value);
        state.pane().editor.cursor = state.pane().editor.text.len();
        state.edit_after(before);
    }
    Ok(())
}

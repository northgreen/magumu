//! 统一动作执行计划：本地语义操作不产生目录RPC，外部handler持有代次租约
//!
//! 异步派发固定原窗口、Buffer和注册代次，焦点改变不能把旧结果重定向到新目标。
//! 目录任务负责等待扩展，结果经Desktop检查后提交；取消等待不等于撤销已发生的外部操作
use super::{
    control::{execute_text, reply},
    desktop::InputReply,
};
use composition_compat::{ComponentValue, GuestContext};
use composition_host::Application;
use magumu_session_api::{Error, Result};
use std::{cell::RefCell, rc::Rc};

/// 排队时固定身份，不能在await后重新从当前焦点推导原目标。
/// handler身份补足owner身份：同一提供者也可能撤销后重新注册同名动作。
struct DispatchTarget {
    window: Option<crate::framework::WindowId>,
    buffer: Option<crate::framework::BufferId>,
    action_owner: Option<composition_core::BindingId>,
    handler: Option<u64>,
    command_generation: Option<u64>,
}
impl DispatchTarget {
    fn capture(ui: &crate::Ui, action: &str) -> Self {
        let window = ui.desktop.focused();
        let entries = ui.action_directory.entries.borrow();
        let entry = entries.get(super::action_registry::reference(action).0);
        Self {
            window,
            buffer: window
                .and_then(|id| ui.desktop.window(id).map(|view| view.buffer)),
            action_owner: entry.map(|entry| entry.owner.identity()),
            handler: entry.map(|entry| entry.handler.identity()),
            command_generation: command_generation(ui, action),
        }
    }

    fn valid(&self, ui: &crate::Ui, action: &str) -> bool {
        let current = Self::capture(ui, action);
        current.window == self.window
            && current.buffer == self.buffer
            && current.action_owner == self.action_owner
            && current.handler == self.handler
            && current.command_generation == self.command_generation
    }
}

fn command_generation(ui: &crate::Ui, action: &str) -> Option<u64> {
    let name = action.strip_prefix("command:")?;
    ui.commands
        .iter()
        .find(|spec| spec.name == name)
        .map(|spec| spec.generation)
}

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
    // 捕获只发生一次；UI借用在建立后台任务之前结束。
    let (directory, expected, input_generation) = {
        let ui = state.borrow();
        (
            ui.action_directory.clone(),
            DispatchTarget::capture(&ui, &action),
            ui.input_state.generation(),
        )
    };
    let window = expected.window;
    let key = format!("{action}:{window:?}");
    let operation_key = format!(
        "{}:{window:?}",
        super::action_registry::reference(&action).0
    );
    // queued管理等待任务，busy由实际core回调管理；取消等待不能清掉busy。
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
    state.borrow_mut().notify(
        crate::notifications::Level::Debug,
        format!("动作运行中：{action}"),
    );
    let reply = reply(&state.borrow(), None);
    let pending = QueuedAction {
        action,
        args,
        target,
        expected,
        input_generation,
        queued,
    };
    directory
        .tasks
        .borrow_mut()
        .retain(|_, task| !task.is_finished());
    directory.tasks.borrow_mut().insert(
        key,
        tokio::task::spawn_local(pending.run(
            app.clone(),
            root.clone(),
            state.clone(),
            changes.clone(),
        )),
    );
    Ok(reply)
}

/// 等待任务持有queued租约，真正进入core后的busy租约由注册处理器持有。
struct QueuedAction {
    action: String,
    args: serde_json::Value,
    target: Option<super::scene_actions::Target>,
    expected: DispatchTarget,
    input_generation: u64,
    queued: Busy,
}
impl QueuedAction {
    async fn run(
        self,
        app: Application,
        root: GuestContext,
        state: Rc<RefCell<crate::Ui>>,
        changes: tokio::sync::watch::Sender<u64>,
    ) {
        let Self {
            action,
            args,
            target,
            expected,
            input_generation,
            queued,
        } = self;
        let _queued = queued;
        let valid = {
            let ui = state.borrow();
            target.as_ref().is_none_or(|target| target.valid(&ui))
                && expected.valid(&ui, &action)
        };
        let result = if valid {
            invoke_with_target(&app, &root, &state, &action, args, target).await
        } else {
            Err(Error::InvalidTransition("动作目标已改变，未执行".into()))
        };
        let result = result.and_then(|response| {
            validate_queued_reply(&state.borrow(), &action, &expected, response)
        });
        commit_result(
            &mut state.borrow_mut(),
            &action,
            result,
            input_generation,
        );
        super::desktop::touch(&changes);
    }
}

fn validate_queued_reply(
    ui: &crate::Ui,
    action: &str,
    expected: &DispatchTarget,
    response: InputReply,
) -> Result<InputReply> {
    // 本地窗口命令可主动切焦点；有业务结果时仍须在入队前复核。
    if (response.command.is_some() || response.quitting)
        && !expected.valid(ui, action)
    {
        return Err(Error::InvalidTransition(
            "动作目标已改变，结果未提交".into(),
        ));
    }
    Ok(response)
}

fn commit_result(
    ui: &mut crate::Ui,
    action: &str,
    result: Result<InputReply>,
    input_generation: u64,
) {
    match result {
        Ok(response) if response.command.is_some() || response.quitting => {
            if ui.pending_actions.len() < 64 {
                ui.pending_actions.push_back(response);
            } else {
                ui.notify(
                    crate::notifications::Level::Warning,
                    "待提交动作已达64项，结果未提交",
                );
            }
        }
        Ok(_) => {}
        Err(error) => {
            // 旧动作失败只结束自己的输入会话，不关闭后来进入的新Hydra。
            if ui.input_state.generation() == input_generation {
                ui.input_state.cancel();
            }
            ui.notify_action_failure(action, &error);
        }
    }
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
    if action.starts_with("ui.terminal.") {
        crate::actions::validate(action, &args)?;
        crate::embedded_terminal::action(state, action).await?;
        return Ok(reply(&state.borrow(), None));
    }
    if action == "ui.mouse.toggle" {
        crate::actions::validate(action, &args)?;
        super::clipboard::terminal::toggle(app, root, state).await?;
        return Ok(reply(&state.borrow(), None));
    }
    if matches!(action, "output.copy" | "output.source") {
        crate::actions::validate(action, &args)?;
        crate::workspace::selection::copy(
            app,
            root,
            state,
            action == "output.source",
        )
        .await?;
        return Ok(reply(&state.borrow(), None));
    }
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
        return invoke_registered(
            app,
            root,
            state,
            (action, version),
            args,
            target,
            entry,
        )
        .await;
    }
    invoke_builtin(app, root, state, action, version, args).await
}

async fn invoke_registered(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    reference: (&str, u32),
    args: serde_json::Value,
    target: Option<super::scene_actions::Target>,
    entry: super::action_registry::Entry,
) -> Result<InputReply> {
    let (action, version) = reference;
    let (expected, request) = prepare_registered(
        &state.borrow(),
        action,
        version,
        args,
        target.as_ref(),
        &entry,
    )?;
    let _pin = entry
        .owner
        .pin_live()
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    let scope = app
        .scope_in(root, "ui.action.request", vec![])
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    // pin_live和建Scope均可能让出调度权，真正调用前复核节点与注册身份。
    let valid = {
        let ui = state.borrow();
        target.as_ref().is_none_or(|target| target.valid(&ui))
            && expected.valid(&ui, action)
    };
    if !valid {
        scope
            .close()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        return Err(Error::InvalidTransition("动作目标在执行前已改变".into()));
    }
    let result = async {
        let handler = super::action_registry::RegisteredActionClient::new(
            entry.handler,
            scope.context(),
        )?;
        handler.invoke(request).await
    }
    .await;
    // 无论处理器成功或失败都先清理Scope，不因?跳过回收。
    let cleanup = scope.close().await;
    let message = result.map_err(|error| Error::Protocol(error.to_string()))?;
    cleanup.map_err(|error| Error::Protocol(error.to_string()))?;
    let mut ui = state.borrow_mut();
    validate_action_output(&ui, action, &expected, &message)?;
    ui.notify(crate::notifications::Level::Info, message);
    Ok(reply(&ui, None))
}

fn prepare_registered(
    ui: &crate::Ui,
    action: &str,
    version: u32,
    args: serde_json::Value,
    target: Option<&super::scene_actions::Target>,
    entry: &super::action_registry::Entry,
) -> Result<(DispatchTarget, super::action_registry::Invocation)> {
    // 前置权限与参数检查不await，错误参数不能进入外部处理器。
    {
        let focused = ui
            .desktop
            .focused()
            .and_then(|id| ui.desktop.window(id))
            .and_then(|window| ui.desktop.buffer(window.buffer));
        if ui.desktop.modal().is_some()
            && focused.is_none_or(|buffer| {
                buffer.content.provider != Some(entry.owner.identity())
            })
        {
            return Err(Error::InvalidTransition(
                "模态范围不允许此扩展动作".into(),
            ));
        }
    }
    if entry.descriptor.version != version {
        return Err(Error::InvalidTransition("Action公开版本不匹配".into()));
    }
    let descriptor = entry.descriptor.argument_contract();
    descriptor
        .check_arguments(
            "args",
            &[super::data_tree::DataTree(args.clone())
                .into_value()
                .map_err(|error| Error::InvalidArguments(error.to_string()))?],
        )
        .map_err(|error| Error::InvalidArguments(error.to_string()))?;
    let expected = DispatchTarget::capture(ui, action);
    let request = {
        let window = ui.desktop.focused();
        super::action_registry::Invocation {
            node: target.as_ref().map(|target| target.event.clone()),
            action: action.into(),
            version: entry.descriptor.version,
            arguments: args,
            window: window.map(|id| id.0),
            buffer: window
                .and_then(|id| ui.desktop.window(id))
                .map(|window| window.buffer.0),
            agent: ui.agent().map(|agent| agent.id),
        }
    };
    Ok((expected, request))
}

fn validate_action_output(
    ui: &crate::Ui,
    action: &str,
    expected: &DispatchTarget,
    message: &str,
) -> Result<()> {
    if message.len() > 16_384 {
        return Err(Error::InvalidOutput("动作提示超过16KiB".into()));
    }
    // 处理器可合法更新自己的场景，因此节点revision只在执行前校验。
    // 返回提示仍绑定原Window/Buffer及handler；不能覆盖切焦点后的提示。
    if !expected.valid(ui, action) {
        return Err(Error::InvalidTransition(
            "动作目标已改变，结果未提交".into(),
        ));
    }
    Ok(())
}

async fn invoke_builtin(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    action: &str,
    version: u32,
    args: serde_json::Value,
) -> Result<InputReply> {
    if version != 1 {
        return Err(Error::InvalidTransition("内置Action仅支持版本1".into()));
    }
    if action == "edit.paste_image" {
        return paste_image(app, state).await;
    }
    if action == "group.submit" {
        let changes = state.borrow().viewport_changes.clone();
        return super::control::groups::schedule(app, root, state, &changes);
    }
    let result =
        crate::actions::execute(&mut state.borrow_mut(), action, &args);
    match result {
        Ok(crate::actions::Outcome::Done(command)) => {
            if let Some(command) = command.as_ref()
                && matches!(
                    command.as_ref(),
                    magumu_session_api::Command::Collaborate(_)
                )
                && action.starts_with("group.")
            {
                let changes = state.borrow().viewport_changes.clone();
                return super::control::groups::schedule_command(
                    app,
                    root,
                    state,
                    &changes,
                    command.as_ref().clone(),
                );
            }
            Ok(reply(&state.borrow(), command.map(|command| *command)))
        }
        Ok(crate::actions::Outcome::Submit(text)) => {
            execute_text(app, root, state, text).await
        }
        Ok(crate::actions::Outcome::Complete) => {
            Ok(reply(&state.borrow(), None))
        }
        Ok(crate::actions::Outcome::AcceptCandidate) => {
            super::argument_completion::accept(app, root, state).await?;
            Ok(reply(&state.borrow(), None))
        }
        Err(error) => {
            state.borrow_mut().input_state.cancel();
            Err(error)
        }
    }
}
/// 剪贴板读取不持有Ui借用，回到原窗口/Buffer才提交草稿
async fn paste_image(
    app: &Application,
    state: &Rc<RefCell<crate::Ui>>,
) -> Result<InputReply> {
    let (target, cancel) = {
        let mut ui = state.borrow_mut();
        if !ui.focused_editable() {
            return Err(Error::InvalidTransition("当前Buffer不可编辑".into()));
        }
        if ui.pane().attachments.len()
            >= magumu_session_api::attachments::MAX_IMAGES
        {
            return Err(Error::InvalidArguments("附件草稿最多8张".into()));
        }
        let cancel = ui.pane().attachment_cancel.child_token();
        (DispatchTarget::capture(&ui, "edit.paste_image"), cancel)
    };
    let backend = crate::clipboard::ClipboardBackend::detect()?;
    let paste = backend
        .paste(magumu_session_api::AttachmentStore::user()?, cancel.clone());
    tokio::pin!(paste);
    let root_cancel = app.cancellation();
    let image = tokio::select! {
        result = &mut paste => result?,
        _ = root_cancel.cancelled() => {
            cancel.cancel();
            paste.await?
        }
    };
    let mut ui = state.borrow_mut();
    if !target.valid(&ui, "edit.paste_image") {
        return Err(Error::InvalidTransition(
            "输入目标已改变，图片未加入草稿".into(),
        ));
    }
    let message = format!(
        "附件 {}：{}×{} {}；Alt+Backspace删除末张",
        ui.pane().attachments.len() + 1,
        image.width,
        image.height,
        image.mime
    );
    ui.notify(crate::notifications::Level::Info, message);
    ui.pane().attachments.push(image);
    Ok(reply(&ui, None))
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

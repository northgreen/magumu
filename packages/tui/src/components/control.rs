//! Desktop的受限写接口，与公开Buffer接口属于同一个core组件
//!
//! 本地按键先解析语义动作，再按能力派发；公开扩展不能伪造受限业务命令。
//! RefCell借用只覆盖同步状态访问，等待组件前必须释放，避免回调重入借用冲突
use super::desktop::{InputAction, InputReply};
use crate::{Ui, View};
use composition_compat::{
    Contract, ExportObject, GuestContext, LocalExecutor, Object,
    component_interface,
};
use composition_host::Application;
use magumu_session_api::Error;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::watch;
mod attachments;
mod context_tools;
pub(super) mod groups;
mod inspection;
mod network_audit;
mod role_inspection;
mod tool_inspection;
#[cfg(test)]
mod wheel_tests;
pub(super) const INTERFACE: &str = "ui.desktop_control/v3";
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn notice_can_change_focus_but_not_origin_binding_or_registration() {
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        ui.initialize_workspace();
        let tab = ui.desktop.active_tab().unwrap();
        let original = ui.desktop.focused().unwrap();
        ui.commands.push(crate::commands::SlashCommand {
            name: "/probe".into(),
            usage: String::new(),
            syntax: Default::default(),
            description: "test".into(),
            shortcut: None,
            generation: 7,
        });
        let request = capture_command(&ui, "/probe".into()).unwrap();
        let buffer = ui
            .desktop
            .create_buffer("panel", crate::AppBuffer::extension());
        let panel = ui.desktop.add_tiled(tab, buffer, true).unwrap();
        ui.desktop.focus(panel).unwrap();
        assert!(validate_notice_target(&ui, &request).is_ok());
        assert!(matches!(
            validate_command_target(&ui, &request),
            Err(Error::InvalidTransition(_))
        ));

        ui.commands.last_mut().unwrap().generation = 8;
        assert!(validate_notice_target(&ui, &request).is_err());
        ui.commands.last_mut().unwrap().generation = 7;
        ui.desktop.close_window(original).unwrap();
        assert!(validate_notice_target(&ui, &request).is_err());
    }
    #[test]
    fn generated_control_uses_shared_window_snapshot_contract() {
        let mut previous = Contract {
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
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 3;
        previous
            .methods
            .get_mut("commands_changed")
            .unwrap()
            .arguments = vec![
            String::shape(&mut previous.types),
            u64::shape(&mut previous.types),
        ];
        previous.methods.get_mut("snapshot").unwrap().output =
            super::super::DesktopSnapshot::shape(&mut previous.types);
        previous.methods.get_mut("dispatch").unwrap().arguments =
            vec![InputAction::shape(&mut previous.types)];
        previous.methods.get_mut("dispatch").unwrap().output =
            magumu_session_api::Result::<InputReply>::shape(
                &mut previous.types,
            );
        previous.methods.get_mut("command").unwrap().arguments =
            vec![CommandInput::shape(&mut previous.types)];
        previous.methods.get_mut("command").unwrap().output =
            magumu_session_api::Result::<InputReply>::shape(
                &mut previous.types,
            );
        previous.methods.insert(
            "snapshot_ready".into(),
            Method {
                arguments: vec![u64::shape(&mut previous.types)],
                output: magumu_session_api::Result::<InputReply>::shape(
                    &mut previous.types,
                ),
            },
        );
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
pub(super) fn contract() -> Contract {
    Control::contract()
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.input", version = 2)]
pub(super) struct CommandInput {
    pub buffer: Option<u64>,
    pub text: String,
    pub window: Option<u64>,
    pub agent: Option<magumu_session_api::Id>,
}
pub(super) struct Control {
    pub application: Application,
    pub root: GuestContext,
    /// 当前代码归属；导出时固定到真实服务代次，独立于调用者身份。
    pub code_owner: composition_core::ActivationOwner,
    pub state: Rc<RefCell<Ui>>,
    pub changes: watch::Sender<u64>,
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
#[component_interface(namespace = "ui", name = "desktop_control", version = 3)]
impl Control {
    pub async fn snapshot_ready(
        &self,
        caller: GuestContext,
        ticket: u64,
    ) -> composition_compat::Result<magumu_session_api::Result<InputReply>>
    {
        super::argument_completion::schedule(
            &self.application,
            &self.root,
            &self.state,
            &self.changes,
        );
        self.refresh_commands().await?;
        let lease = self
            .code_owner
            .pin()
            .await
            .map_err(composition_compat::Error::from)?;
        let snapshot = match self
            .state
            .borrow_mut()
            .prepared_snapshots
            .take(ticket, caller.identity())
        {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error)),
        };
        let retired = self.state.borrow_mut().replace_snapshot(snapshot);
        super::history_pages::schedule(
            &self.application,
            &self.root,
            &self.state,
            &self.changes,
        );
        let output = retire_snapshot(retired, lease)
            .await
            .map(|()| reply(&self.state.borrow(), None));
        super::completion::schedule(
            &self.application,
            &self.root,
            &self.state,
            &self.changes,
        )
        .await
        .map_err(foreign)?;
        super::desktop::touch(&self.changes);
        Ok(output)
    }
    pub fn commands_dirty(&self) -> composition_compat::Result<()> {
        self.state.borrow_mut().commands_dirty = true;
        Ok(())
    }
    pub fn snapshot(
        &self,
    ) -> composition_compat::Result<super::DesktopSnapshot> {
        Ok(super::snapshot::capture(&self.state.borrow()))
    }
    pub fn completion_offline(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<()> {
        let mut state = self.state.borrow_mut();
        if state.completion_owner == Some(caller.identity()) {
            state.completion_owner = None;
            super::completion::empty(&mut state, Some("候选提供者离线"));
            super::desktop::touch(&self.changes);
        }
        Ok(())
    }
    pub fn commands_changed(
        &self,
        name: String,
        generation: u64,
    ) -> composition_compat::Result<()> {
        let mut state = self.state.borrow_mut();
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
        super::desktop::touch(&self.changes);
        Ok(())
    }
    pub fn initialize(&self) -> composition_compat::Result<()> {
        let mut state = self.state.borrow_mut();
        if state.desktop.tabs().next().is_none() {
            state.initialize_workspace();
            super::desktop::touch(&self.changes);
        }
        Ok(())
    }
    /// 切换初始会话窗口的业务内容，保留当前Tab与焦点。
    pub fn select(&self, index: u8) -> composition_compat::Result<()> {
        let view = match index {
            0 => View::Agents,
            1 => View::Tasks,
            2 => View::Inbox,
            3 => View::Components,
            _ => return Err(foreign("默认视图索引必须为0..3")),
        };
        self.state.borrow_mut().select_view(view).map_err(foreign)?;
        super::desktop::touch(&self.changes);
        Ok(())
    }
    pub async fn command(
        &self,
        request: CommandInput,
    ) -> composition_compat::Result<magumu_session_api::Result<InputReply>>
    {
        if let Err(error) =
            validate_input_target(&self.state.borrow(), &request)
        {
            return Ok(Err(error));
        }
        if request.text.split_whitespace().next() == Some("/inspect") {
            if request.text.split_whitespace().nth(1) == Some("roles") {
                return Ok(role_inspection::schedule(self, request));
            }
            if request.text.split_whitespace().nth(1) == Some("tools") {
                return Ok(tool_inspection::schedule(self, request));
            }
            if request.text.split_whitespace().nth(1) == Some("network") {
                return Ok(network_audit::execute(self, request).await);
            }
            return Ok(inspection::execute(self, request).await);
        }
        if request.text.split_whitespace().next() == Some("/ctx") {
            return Ok(context_tools::execute(self, request).await);
        }
        let text = match attachments::prepare(
            &self.application,
            &self.root,
            &self.state,
            request.text.clone(),
        )
        .await
        {
            Ok(text) => text,
            Err(error) => return Ok(Err(error)),
        };
        let mut state = self.state.borrow_mut();
        if let Err(error) = validate_input_target(&state, &request) {
            return Ok(Err(error));
        }
        let output = state.command(text).map(|command| reply(&state, command));
        Ok(output)
    }
    pub async fn dispatch(
        &self,
        input: InputAction,
    ) -> composition_compat::Result<magumu_session_api::Result<InputReply>>
    {
        if matches!(&input, InputAction::Prepare { .. }) {
            super::history_pages::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
            );
        }
        // 输入提供者或内嵌终端等待期间，全局退出键仍由同一键位表解析。
        let quit_key = match &input {
            InputAction::Key(key) => {
                crate::keys::safety(&self.state.borrow(), *key)
                    .filter(|(action, _)| action == "ui.quit")
                    .map(|_| *key)
            }
            _ => None,
        };
        if let Some(key) = quit_key {
            let response = self.key(key).await;
            super::desktop::touch(&self.changes);
            return Ok(response);
        }
        // 滚轮不改草稿、命令或正文，避开目录查询及完整内容准备通知。
        match crate::embedded_terminal::dispatch(&self.state, input.clone())
            .await
        {
            Ok(true) => {
                super::desktop::touch(&self.changes);
                return Ok(Ok(reply(&self.state.borrow(), None)));
            }
            Err(error) => return Ok(Err(error)),
            Ok(false) => {}
        }
        // 独立视口唤醒保留其他组件同时发出的完整内容通知。
        if let InputAction::Mouse(event) = &input
            && matches!(
                event.kind,
                crossterm::event::MouseEventKind::ScrollUp
                    | crossterm::event::MouseEventKind::ScrollDown
            )
            && self
                .state
                .borrow()
                .wheel_viewport_only(event.column, event.row)
        {
            let mut state = self.state.borrow_mut();
            let result = super::desktop::dispatch(&mut state, input);
            state.viewport_changes.send_modify(|revision| {
                *revision = revision.wrapping_add(1);
            });
            drop(state);
            super::history_pages::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
            );
            return Ok(result);
        }
        // 高频业务进度仍经受管输入服务，只在真实展示变化时唤醒 Prepare。
        if matches!(input, InputAction::TextDeltas(_)) {
            let mut state = self.state.borrow_mut();
            let generation = state.content_generation;
            let result = super::desktop::dispatch(&mut state, input);
            if state.content_generation != generation {
                super::desktop::touch(&self.changes);
            }
            return Ok(result);
        }
        let safety = if let InputAction::Key(key) = &input {
            crate::keys::safety(&self.state.borrow(), *key).map(|_| *key)
        } else {
            None
        };
        if let Some(key) = safety {
            let response = self.key(key).await;
            super::completion::invalidate(&mut self.state.borrow_mut());
            super::desktop::touch(&self.changes);
            return Ok(response);
        }
        let notify =
            !matches!(input, InputAction::Prepare { .. } | InputAction::State);
        // 客体终端已先经受管接口处理；宿主移动没有悬停语义。
        if matches!(&input, InputAction::Mouse(event)
            if event.kind == crossterm::event::MouseEventKind::Moved)
        {
            return Ok(Ok(reply(&self.state.borrow(), None)));
        }
        let refresh_completion = !matches!(input, InputAction::Mouse(_));
        if refresh_completion {
            super::argument_completion::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
            );
            self.refresh_commands().await?;
            if matches!(
                input,
                InputAction::Key(_)
                    | InputAction::Prepare { .. }
                    | InputAction::Mouse(_)
            ) {
                super::completion::schedule(
                    &self.application,
                    &self.root,
                    &self.state,
                    &self.changes,
                )
                .await
                .map_err(foreign)?;
            }
        }
        let failure_action = match &input {
            InputAction::Invoke { action, .. } => Some(action.clone()),
            InputAction::Key(_) => Some("keymap".into()),
            InputAction::Mouse(_) => Some("mouse".into()),
            _ => None,
        };
        let notification_revision =
            self.state.borrow().failure_notification_revision();
        let history_action = match &input {
            InputAction::Invoke { action, .. } => super::history_pages::action(
                &mut self.state.borrow_mut(),
                action,
            ),
            _ => false,
        };
        if history_action {
            super::history_pages::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
            );
            super::desktop::touch(&self.changes);
            return Ok(Ok(reply(&self.state.borrow(), None)));
        }
        let output = match input {
            InputAction::Invoke { action, args } => {
                super::action_dispatch::invoke(
                    &self.application,
                    &self.root,
                    &self.state,
                    &action,
                    args,
                )
                .await
            }
            InputAction::Prepare { width, height } => super::content::prepare(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
                width,
                height,
            )
            .await
            .map(|_| reply(&self.state.borrow(), None)),
            InputAction::Snapshot(snapshot) => {
                let lease = self
                    .code_owner
                    .pin()
                    .await
                    .map_err(composition_compat::Error::from)?;
                let retired =
                    self.state.borrow_mut().replace_snapshot(*snapshot);
                retire_snapshot(retired, lease)
                    .await
                    .map(|()| reply(&self.state.borrow(), None))
            }
            InputAction::Key(key) => self.key(key).await,
            InputAction::Mouse(event) => mouse(self, event),
            input => {
                super::desktop::dispatch(&mut self.state.borrow_mut(), input)
            }
        };
        super::history_pages::schedule(
            &self.application,
            &self.root,
            &self.state,
            &self.changes,
        );
        if refresh_completion {
            super::completion::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
            )
            .await
            .map_err(foreign)?;
        }
        if notify {
            if let (Some(action), Err(error)) = (failure_action, &output) {
                let mut ui = self.state.borrow_mut();
                if ui.failure_notification_revision() == notification_revision {
                    ui.notify_action_failure(&action, error);
                }
            }
            super::desktop::touch(&self.changes);
        }
        if let Err(error) =
            crate::embedded_terminal::reconcile_closed(&self.state).await
        {
            return Ok(Err(error));
        }
        Ok(output)
    }
}
impl Control {
    async fn refresh_commands(&self) -> composition_compat::Result<()> {
        if !self.state.borrow().commands_dirty {
            return Ok(());
        }
        self.state.borrow_mut().commands_dirty = false;
        let catalogue = if self
            .application
            .provider(super::command_registry::INTERFACE)
            .await?
            .is_some()
        {
            super::command_registry::snapshot(&self.application, &self.root)
                .await
        } else {
            Err(Error::Unknown("命令目录离线".into()))
        };
        match catalogue {
            Ok(catalogue) => self.state.borrow_mut().set_commands(catalogue),
            Err(error) => {
                let mut state = self.state.borrow_mut();
                state.set_commands(vec![]);
                state.notify(
                    crate::notifications::Level::Error,
                    error.to_string(),
                );
                state.sync_candidates();
            }
        }
        Ok(())
    }
}
impl Control {
    pub(super) async fn key(
        &self,
        key: crossterm::event::KeyEvent,
    ) -> magumu_session_api::Result<InputReply> {
        let plan = crate::keys::resolve(&mut self.state.borrow_mut(), key);
        let Some((action, args)) = plan else {
            return Ok(reply(&self.state.borrow(), None));
        };
        if super::history_pages::action(&mut self.state.borrow_mut(), &action) {
            super::history_pages::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
            );
            return Ok(reply(&self.state.borrow(), None));
        }
        if action == "ui.cancel" {
            if super::editor::clipboard::cancel(&self.state) {
                let mut ui = self.state.borrow_mut();
                ui.notify(
                    crate::notifications::Level::Info,
                    "已取消动作等待；已开始的操作按调用租约收尾",
                );
                return Ok(reply(&ui, None));
            }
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
                    ui.notify(
                        crate::notifications::Level::Info,
                        "已取消动作等待；已开始的操作按调用租约收尾",
                    );
                    return Ok(reply(&ui, None));
                }
            }
        }
        if matches!(action.as_str(), "edit.copy" | "edit.paste") {
            return super::editor::clipboard::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
                action == "edit.paste",
            );
        }
        if action.starts_with("edit.") && self.state.borrow().external_editor {
            return super::editor::external_key(
                &self.application,
                &self.root,
                &self.state,
                super::editor::semantic_event(&action, &args, key)?,
            )
            .await;
        }
        if action == "group.submit"
            || (action == "edit.submit"
                && self.state.borrow().group_mode().is_some())
        {
            return groups::schedule(
                &self.application,
                &self.root,
                &self.state,
                &self.changes,
            );
        }
        if action == "edit.submit" {
            let outcome = crate::actions::execute(
                &mut self.state.borrow_mut(),
                &action,
                &args,
            )?;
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
                        execute_text(
                            &self.application,
                            &self.root,
                            &self.state,
                            text,
                        )
                        .await
                    }
                }
                crate::actions::Outcome::Done(command) => Ok(reply(
                    &self.state.borrow(),
                    command.map(|command| *command),
                )),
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
        if matches!(action.as_str(), "candidate.accept" | "candidate.submit")
            && self.state.borrow().pane_ref().is_some_and(|pane| {
                pane.completion.requires_validation(&pane.editor)
            })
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
        super::action_dispatch::invoke(
            &self.application,
            &self.root,
            &self.state,
            &action,
            args,
        )
        .await
    }
    pub fn export(
        self,
        owner: GuestContext,
        executor: &LocalExecutor,
    ) -> composition_compat::Result<Object> {
        let bound = Self {
            code_owner: owner.core_owner(),
            ..self
        };
        ExportObject::export(Rc::new(bound), executor, owner)
    }
}
/// 后台释放持有独立代码租约；取消观察后仍先析构数据再交还租约。
async fn retire_snapshot(
    snapshot: impl Send + 'static,
    lease: impl Send + 'static,
) -> magumu_session_api::Result<()> {
    tokio::task::spawn_blocking(move || {
        drop(snapshot);
        drop(lease);
    })
    .await
    .map_err(|error| Error::Protocol(format!("快照回收任务失败：{error}")))
}

#[cfg(test)]
mod snapshot_retirement_tests {
    use super::retire_snapshot;

    struct WaitingDrop {
        started: Option<tokio::sync::oneshot::Sender<std::thread::ThreadId>>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl Drop for WaitingDrop {
        fn drop(&mut self) {
            self.started
                .take()
                .unwrap()
                .send(std::thread::current().id())
                .unwrap();
            // 误回归为主域释放时由超时解除，避免测试自身永久挂起。
            let _ = self
                .release
                .recv_timeout(std::time::Duration::from_millis(500));
        }
    }

    #[tokio::test]
    async fn pending_retirement_keeps_ui_localset_responsive() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let ui_thread = std::thread::current().id();
                let (started, entered) = tokio::sync::oneshot::channel();
                let (release, held) = std::sync::mpsc::channel();
                let pending = tokio::task::spawn_local(retire_snapshot(
                    WaitingDrop {
                        started: Some(started),
                        release: held,
                    },
                    (),
                ));
                assert_ne!(entered.await.unwrap(), ui_thread);
                tokio::time::timeout(
                    std::time::Duration::from_millis(100),
                    tokio::time::sleep(std::time::Duration::from_millis(1)),
                )
                .await
                .unwrap();
                assert!(!pending.is_finished());
                release.send(()).unwrap();
                pending.await.unwrap().unwrap();
            })
            .await;
    }

    struct HeldDrop {
        entered: Option<tokio::sync::oneshot::Sender<()>>,
        release: std::sync::mpsc::Receiver<()>,
    }
    impl Drop for HeldDrop {
        fn drop(&mut self) {
            // Sender断开亦可退出，断言失败时后台释放不会挂住测试运行时。
            let _ = self.entered.take().unwrap().send(());
            let _ = self.release.recv();
        }
    }

    struct LeaseWitness {
        lease: Option<composition_core::CallLease>,
        released: std::sync::Arc<std::sync::atomic::AtomicBool>,
        completed: Option<tokio::sync::oneshot::Sender<()>>,
    }
    impl Drop for LeaseWitness {
        fn drop(&mut self) {
            drop(self.lease.take());
            self.released
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = self.completed.take().unwrap().send(());
        }
    }

    #[tokio::test]
    async fn cancelled_wait_keeps_real_lease_until_snapshot_drop_finishes() {
        tokio::task::LocalSet::new()
            .run_until(async {
                use std::sync::{
                    Arc,
                    atomic::{AtomicBool, Ordering},
                };
                let app = composition_host::Application::new();
                app.start().await.unwrap();
                let scope =
                    app.scope_root("snapshot.drop", vec![]).await.unwrap();
                let lease = scope.context().pin_installed().await.unwrap();
                let released = Arc::new(AtomicBool::new(false));
                let (entered, started) = tokio::sync::oneshot::channel();
                let (release, held) = std::sync::mpsc::channel();
                let (completed, done) = tokio::sync::oneshot::channel();
                let pending = tokio::task::spawn_local(retire_snapshot(
                    HeldDrop {
                        entered: Some(entered),
                        release: held,
                    },
                    LeaseWitness {
                        lease: Some(lease),
                        released: released.clone(),
                        completed: Some(completed),
                    },
                ));
                started.await.unwrap();
                pending.abort();
                assert!(pending.await.unwrap_err().is_cancelled());
                assert!(!released.load(Ordering::SeqCst));
                release.send(()).unwrap();
                done.await.unwrap();
                assert!(released.load(Ordering::SeqCst));
                scope.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            })
            .await;
    }
}

fn mouse(
    control: &Control,
    event: crossterm::event::MouseEvent,
) -> magumu_session_api::Result<InputReply> {
    use crossterm::event::{MouseButton, MouseEventKind};
    if event.kind == MouseEventKind::Down(MouseButton::Left)
        && control
            .state
            .borrow_mut()
            .notification_click(event.column, event.row)
    {
        return Ok(reply(&control.state.borrow(), None));
    }
    let click = if event.kind == MouseEventKind::Down(MouseButton::Left) {
        super::scene_actions::hit(
            &control.state.borrow(),
            event.column,
            event.row,
        )
    } else {
        None
    };
    let response = super::desktop::dispatch(
        &mut control.state.borrow_mut(),
        InputAction::Mouse(event),
    )?;
    if let Some(click) = click {
        if !click.target.valid(&control.state.borrow()) {
            return Err(magumu_session_api::Error::InvalidTransition(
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
) -> magumu_session_api::Result<InputReply> {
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
        let text = attachments::prepare(application, root, state, text).await?;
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
) -> magumu_session_api::Result<InputReply> {
    if !text.trim_start().starts_with('/') {
        return execute_text(application, root, state, text).await;
    }
    let request = capture_command(&state.borrow(), text)?;
    let output =
        super::command_registry::execute(application, root, request.clone())
            .await?;
    match output {
        super::command_registry::Execution::UserText(text) => {
            let mut state = state.borrow_mut();
            validate_command_target(&state, &request)?;
            let command = state.expanded_user_message(text)?;
            Ok(reply(&state, command))
        }
        // 内置查询页可主动切焦点；业务提交的返回值必须仍属于原目标。
        super::command_registry::Execution::Builtin(response) => {
            if response.command.is_some() || response.quitting {
                validate_command_target(&state.borrow(), &request)?;
            }
            Ok(*response)
        }
        super::command_registry::Execution::Notice(message) => {
            let mut state = state.borrow_mut();
            validate_notice_target(&state, &request)?;
            state.notify(crate::notifications::Level::Info, message);
            Ok(reply(&state, None))
        }
    }
}

/// 提示属于全局状态栏；扩展装配可主动聚焦自己的窗口。
/// 仍核对原窗口绑定及注册代次，但不把合法切焦点误判成业务结果重定向。
fn validate_notice_target(
    state: &Ui,
    request: &super::command_registry::Invocation,
) -> magumu_session_api::Result<()> {
    let name = request.text.split_whitespace().next().unwrap_or("");
    let same_command = state
        .commands
        .iter()
        .any(|spec| spec.name == name && spec.generation == request.generation);
    let buffer = request
        .window
        .and_then(|id| state.desktop.window(crate::framework::WindowId(id)))
        .map(|window| window.buffer.0);
    if !same_command || buffer != request.buffer {
        return Err(Error::InvalidTransition(
            "命令目标已变化，结果未提交".into(),
        ));
    }
    Ok(())
}

/// 捕获命令和视图身份，不在异步目录调用之后重新选择命令或agent。
fn capture_command(
    state: &Ui,
    text: String,
) -> magumu_session_api::Result<super::command_registry::Invocation> {
    let name = text.split_whitespace().next().unwrap_or("");
    let command = state
        .commands
        .iter()
        .find(|spec| spec.name == name)
        .ok_or_else(|| {
            Error::InvalidArguments(format!("命令不存在或已卸载：{name}"))
        })?;
    let window = state.desktop.focused();
    Ok(super::command_registry::Invocation {
        text,
        generation: command.generation,
        window: window.map(|id| id.0),
        buffer: window
            .and_then(|id| state.desktop.window(id))
            .map(|window| window.buffer.0),
        agent: state.agent().map(|agent| agent.id),
    })
}

fn validate_command_target(
    state: &Ui,
    request: &super::command_registry::Invocation,
) -> magumu_session_api::Result<()> {
    let window = state.desktop.focused();
    let buffer = window
        .and_then(|id| state.desktop.window(id).map(|view| view.buffer.0));
    let name = request.text.split_whitespace().next().unwrap_or("");
    let same_command = state
        .commands
        .iter()
        .any(|spec| spec.name == name && spec.generation == request.generation);
    if !same_command
        || window.map(|id| id.0) != request.window
        || buffer != request.buffer
        || state.agent().map(|agent| agent.id) != request.agent
    {
        return Err(Error::InvalidTransition(
            "命令目标已变化，结果未提交".into(),
        ));
    }
    Ok(())
}
fn validate_input_target(
    state: &Ui,
    request: &CommandInput,
) -> magumu_session_api::Result<()> {
    if state.desktop.focused().map(|id| id.0) != request.window
        || state
            .desktop
            .focused()
            .and_then(|id| state.desktop.window(id))
            .map(|window| window.buffer.0)
            != request.buffer
        || state.agent().map(|agent| agent.id) != request.agent
    {
        return Err(Error::InvalidTransition(
            "命令目标窗口已变化，内容保留在输入历史".into(),
        ));
    }
    Ok(())
}
pub(super) fn reply(
    state: &Ui,
    command: Option<magumu_session_api::Command>,
) -> InputReply {
    let auto_assign = if state.auto_assign
        && matches!(
            command,
            Some(
                magumu_session_api::Command::CreateTask { .. }
                    | magumu_session_api::Command::CreateTaskWithContent { .. }
            )
        ) {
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

//! 真实 core 调用覆盖取消、延迟接受及最新草稿提交。
use super::*;
use composition_compat::{ExportObject, component_interface};
use crossterm::event::{KeyCode, KeyModifiers};
use proptest::prelude::*;
use std::cell::Cell;
use tokio::sync::Notify;

#[derive(Clone, Copy)]
enum Output {
    Choices,
    Empty,
    Invalid,
    Failure,
}
struct Provider {
    delay: Cell<Duration>,
    output: Cell<Output>,
    active: Rc<Cell<usize>>,
    peak: Cell<usize>,
    started: Notify,
}
struct Call(Rc<Cell<usize>>);
impl Drop for Call {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}
#[component_interface(namespace = "ui", name = "completion", version = 3)]
impl Provider {
    pub async fn filter(
        &self,
        request: Request,
    ) -> composition_compat::Result<Result<Vec<Choice>>> {
        self.active.set(self.active.get() + 1);
        self.peak.set(self.peak.get().max(self.active.get()));
        let _call = Call(self.active.clone());
        self.started.notify_one();
        tokio::time::sleep(self.delay.get()).await;
        Ok(match self.output.get() {
            Output::Empty => Ok(vec![]),
            Output::Invalid => Ok(vec![Choice {
                name: "/absent".into(),
                generation: u64::MAX,
            }]),
            Output::Failure => {
                Err(Error::InvalidOutput("fixture failure".into()))
            }
            Output::Choices => Ok(request
                .commands
                .into_iter()
                .filter(|c| c.name.starts_with(&request.text))
                .map(|c| Choice {
                    name: c.name,
                    generation: c.generation,
                })
                .collect()),
        })
    }
}
struct Fixture {
    control: super::super::super::control::Control,
    root: composition_host::Scope,
    provider: Option<composition_host::Service>,
    service: Rc<Provider>,
}
impl Fixture {
    async fn new() -> Self {
        Self::with_provider(true).await
    }
    async fn with_provider(publish: bool) -> Self {
        let app = Application::new();
        app.start().await.unwrap();
        let root = app.scope_root("completion.test", vec![]).await.unwrap();
        install(&app, &root.context()).await.unwrap();
        let service = Rc::new(Provider {
            delay: Cell::new(Duration::from_millis(30)),
            output: Cell::new(Output::Choices),
            active: Rc::new(Cell::new(0)),
            peak: Cell::new(0),
            started: Notify::new(),
        });
        let provider = if publish {
            let published = service.clone();
            Some(
                app.provide(Provider::contract(), move |owner, executor| {
                    let published = published.clone();
                    Box::pin(async move { published.export(&executor, owner) })
                })
                .await
                .unwrap(),
            )
        } else {
            None
        };
        let mut ui = Ui::new(Default::default());
        ui.initialize_workspace();
        let mut content = crate::AppBuffer::extension();
        content.kind = BufferKind::Editor;
        content.pane = Some(Default::default());
        let buffer = ui.desktop.create_buffer("input", content);
        let window = ui.desktop.focused().unwrap();
        ui.bind_window(window, buffer).unwrap();
        ui.set_commands(crate::commands::builtins());
        ui.commands_dirty = false;
        let control = super::super::super::control::Control {
            application: app,
            root: root.context(),
            code_owner: root.context().core_owner(),
            state: Rc::new(RefCell::new(ui)),
            changes: watch::channel(0).0,
        };
        Self {
            control,
            root,
            provider,
            service,
        }
    }
    async fn key(
        &self,
        code: KeyCode,
    ) -> super::super::super::desktop::InputReply {
        tokio::time::timeout(
            Duration::from_millis(100),
            self.control.dispatch(
                super::super::super::desktop::InputAction::Key(KeyEvent::new(
                    code,
                    KeyModifiers::NONE,
                )),
            ),
        )
        .await
        .expect("收键必须先于慢候选返回")
        .unwrap()
        .unwrap()
    }
    async fn text(&self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c)).await;
        }
    }
    async fn started(&self) {
        tokio::time::timeout(Duration::from_secs(1), async {
            while self.service.active.get() == 0 {
                self.service.started.notified().await;
            }
        })
        .await
        .expect("实际候选调用应已进入提供者");
    }
    async fn settled(&self) {
        let directory = self.control.state.borrow().action_directory.clone();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if directory
                    .tasks
                    .borrow()
                    .get(TASK)
                    .is_none_or(|t| t.is_finished())
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!self.control.state.borrow().completion_refresh.pending);
    }
    fn draft(&self) -> String {
        self.control
            .state
            .borrow()
            .pane_ref()
            .unwrap()
            .editor
            .text
            .clone()
    }
    async fn close(mut self) {
        drain(&self.control.state).await.unwrap();
        assert_eq!(self.service.active.get(), 0);
        assert!(
            !self
                .control
                .state
                .borrow()
                .action_directory
                .tasks
                .borrow()
                .contains_key(TASK)
        );
        if let Some(provider) = self.provider.take() {
            provider.retire().await.unwrap();
        }
        self.root.close().await.unwrap();
        self.control.application.shutdown().await.unwrap();
        assert_eq!(self.control.application.executor().live_endpoints(), 0);
    }
}

#[tokio::test]
async fn pending_tab_escape_dismisses_without_stopping_the_active_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for dismiss_key in [KeyCode::Esc, KeyCode::F(6)] {
                let f = Fixture::new().await;
                f.service.delay.set(Duration::from_millis(150));
                {
                    use magumu_session_api::{
                        Agent, Execution, Session, Task, TaskState,
                    };
                    let mut ui = f.control.state.borrow_mut();
                    ui.snapshot.agents.insert(
                        1,
                        Agent {
                            id: 1,
                            name: "fixture".into(),
                            role: "reviewer".into(),
                            model: "fixture".into(),
                            workspace: std::env::temp_dir(),
                            session: 2,
                            current: Some(3),
                            queue: vec![],
                            revision: 0,
                            enabled: true,
                            backend: None,
                        },
                    );
                    ui.snapshot.tasks.insert(
                        3,
                        Task {
                            budget: Default::default(),
                            usage: Default::default(),
                            completion: None,
                            acceptance: String::new(),
                            parent: None,
                            dependencies: vec![],
                            execution: Execution {
                                id: 3,
                                title: "fixture".into(),
                                assigned: Some(1),
                                state: TaskState::Running,
                                revision: 0,
                                lease: 1,
                                attempts: vec![4],
                                result: None,
                                error: None,
                                authority: None,
                                ceiling: None,
                                handoff_ceilings: Default::default(),
                                blocks: vec![],
                            },
                        },
                    );
                    ui.snapshot.sessions.insert(
                        2,
                        Session {
                            id: 2,
                            recovery: Default::default(),
                            messages: vec![],
                            summaries: vec![],
                            context_tokens: 0,
                            context_revision: 0,
                        },
                    );
                    let window = ui.desktop.focused().unwrap();
                    let buffer = ui.desktop.window(window).unwrap().buffer;
                    ui.desktop.buffer_mut(buffer).unwrap().content.agent =
                        Some(1);
                    assert_eq!(ui.agent().unwrap().current, Some(3));
                    if dismiss_key == KeyCode::F(6) {
                        let mut config = ui.keymaps.config.clone();
                        let binding = config
                            .modes
                            .get_mut("candidates")
                            .unwrap()
                            .bindings
                            .iter_mut()
                            .find(|binding| {
                                binding.action.as_deref()
                                    == Some("candidate.dismiss")
                            })
                            .unwrap();
                        binding.keys = vec!["F6".into()];
                        ui.configure_keymap(config).unwrap();
                    }
                }
                f.text("/hel").await;
                f.started().await;
                f.key(KeyCode::Tab).await;
                assert!(
                    f.control.state.borrow().completion_refresh.key.is_some()
                );
                let escaped = f.key(dismiss_key).await;
                assert!(escaped.command.is_none(), "关闭候选须避免业务 stop");
                {
                    let mut ui = f.control.state.borrow_mut();
                    assert!(ui.stop_press.is_none());
                    assert!(ui.completion_refresh.key.is_none());
                    assert!(!pending(&ui));
                    let pane = ui.pane();
                    assert!(!pane.completion.allows_query(&pane.editor));
                    assert!(
                        pane.completion.candidates(&pane.editor).is_empty()
                    );
                }
                f.settled().await;
                assert_eq!(f.draft(), "/hel");
                assert!(f.control.state.borrow().pending_actions.is_empty());
                assert!(f.control.state.borrow().stop_press.is_none());
                assert_eq!(f.service.active.get(), 0);
                f.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn pending_vim_insert_enter_accepts_command_without_newline_or_submit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.service.delay.set(Duration::from_millis(150));
            {
                let config = serde_json::from_value(serde_json::json!({
                    "buffers":[{"buffer":"builtin.editor.0","mode":"vim"}]
                }))
                .unwrap();
                f.control
                    .state
                    .borrow_mut()
                    .configure_keymap(config)
                    .unwrap();
            }
            f.key(KeyCode::Char('i')).await;
            assert_eq!(
                crate::vim::status(&f.control.state.borrow()).trim(),
                "INSERT"
            );
            f.text("/hel").await;
            f.started().await;
            let accepted = f.key(KeyCode::Enter).await;
            assert!(accepted.command.is_none());
            assert_eq!(f.draft(), "/hel");
            assert!(f.control.state.borrow().completion_refresh.key.is_some());
            f.settled().await;
            assert_eq!(f.draft(), "/help ");
            assert!(
                f.control
                    .state
                    .borrow()
                    .pending_actions
                    .iter()
                    .all(|reply| reply.command.is_none())
            );
            assert_eq!(
                crate::vim::status(&f.control.state.borrow()).trim(),
                "INSERT"
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn delayed_tab_and_enter_only_fill_and_edits_cancel_queued_acceptance() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for key in [KeyCode::Tab, KeyCode::Enter] {
                let f = Fixture::new().await;
                f.text("/hel").await;
                f.key(key).await;
                assert_eq!(f.draft(), "/hel");
                f.settled().await;
                assert_eq!(f.draft(), "/help ");
                assert!(
                    f.control
                        .state
                        .borrow()
                        .pending_actions
                        .iter()
                        .all(|reply| reply.command.is_none())
                );
                f.close().await;
            }
            let f = Fixture::new().await;
            f.text("/h").await;
            f.started().await;
            f.key(KeyCode::Enter).await;
            f.text("el").await;
            f.settled().await;
            assert_eq!(f.draft(), "/hel");
            {
                let ui = f.control.state.borrow();
                let projection = ui
                    .pane_ref()
                    .unwrap()
                    .completion
                    .projection
                    .as_ref()
                    .unwrap();
                assert_eq!(projection.text, "/hel");
                assert_eq!(projection.commands[0].name, "/help");
            }
            assert_eq!(f.service.peak.get(), 1);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn optional_policy_missing_appearing_and_withdrawn_keeps_the_same_draft()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut f = Fixture::with_provider(false).await;
            f.text("/hel").await;
            f.settled().await;
            assert_eq!(f.draft(), "/hel");
            assert!(f.control.state.borrow().message.contains("离线"));
            let (window, buffer, revision) = {
                let ui = f.control.state.borrow();
                let window = ui.desktop.focused().unwrap();
                let buffer = ui.desktop.window(window).unwrap().buffer;
                (window, buffer, ui.desktop.buffer(buffer).unwrap().revision)
            };

            let service = f.service.clone();
            f.provider = Some(
                f.control
                    .application
                    .provide(Provider::contract(), move |owner, executor| {
                        let service = service.clone();
                        Box::pin(
                            async move { service.export(&executor, owner) },
                        )
                    })
                    .await
                    .unwrap(),
            );
            schedule(
                &f.control.application,
                &f.control.root,
                &f.control.state,
                &f.control.changes,
            )
            .await
            .unwrap();
            f.settled().await;
            assert!(
                !f.control
                    .state
                    .borrow()
                    .pane_ref()
                    .unwrap()
                    .completion
                    .projection
                    .as_ref()
                    .unwrap()
                    .commands
                    .is_empty()
            );

            f.provider.take().unwrap().retire().await.unwrap();
            schedule(
                &f.control.application,
                &f.control.root,
                &f.control.state,
                &f.control.changes,
            )
            .await
            .unwrap();
            f.settled().await;
            assert_eq!(f.draft(), "/hel");
            {
                let ui = f.control.state.borrow();
                assert_eq!(ui.desktop.focused(), Some(window));
                assert_eq!(ui.desktop.window(window).unwrap().buffer, buffer);
                assert_eq!(
                    ui.desktop.buffer(buffer).unwrap().revision,
                    revision
                );
                assert!(ui.message.contains("离线"));
                assert!(
                    ui.pane_ref()
                        .unwrap()
                        .completion
                        .projection
                        .as_ref()
                        .unwrap()
                        .commands
                        .is_empty()
                );
            }
            assert_eq!(f.service.active.get(), 0);
            assert_eq!(f.service.peak.get(), 1);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn empty_failure_invalid_timeout_and_offline_preserve_queued_enter() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for output in [
                Output::Empty,
                Output::Invalid,
                Output::Failure,
                Output::Choices,
            ] {
                let f = Fixture::new().await;
                f.service.output.set(output);
                if matches!(output, Output::Choices) {
                    f.service.delay.set(Duration::from_millis(300));
                }
                f.text("/hel").await;
                f.key(KeyCode::Enter).await;
                f.settled().await;
                assert_eq!(f.draft(), "/hel");
                assert!(f.control.state.borrow().pending_actions.is_empty());
                assert!(!f.control.state.borrow().message.contains("计算中"));
                f.close().await;
            }
            let mut f = Fixture::new().await;
            f.provider.take().unwrap().retire().await.unwrap();
            f.text("/hel").await;
            f.key(KeyCode::Tab).await;
            f.settled().await;
            assert_eq!(f.draft(), "/hel");
            assert!(f.control.state.borrow().message.contains("离线"));
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn cursor_change_cancels_acceptance_and_close_drains_active_lease() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.service.delay.set(Duration::from_millis(250));
            f.text("/hel").await;
            f.started().await;
            f.key(KeyCode::Tab).await;
            f.key(KeyCode::Left).await;
            f.settled().await;
            assert_eq!(f.draft(), "/hel");
            assert_eq!(
                f.control.state.borrow().pane_ref().unwrap().editor.cursor,
                3
            );
            f.key(KeyCode::Right).await;
            f.started().await;
            tokio::time::timeout(Duration::from_secs(1), f.close())
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn provider_and_command_generations_reject_old_results_and_resume() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut f = Fixture::new().await;
            f.service.delay.set(Duration::from_millis(250));
            f.text("/hel").await;
            f.started().await;
            f.key(KeyCode::Enter).await;
            f.provider.as_ref().unwrap().request_retire().unwrap();
            // 新提供者发布前先取消旧调用，退役等待原 Scope 真正排空。
            schedule(
                &f.control.application,
                &f.control.root,
                &f.control.state,
                &f.control.changes,
            )
            .await
            .unwrap();
            f.settled().await;
            f.provider.take().unwrap().retire().await.unwrap();
            assert_eq!(f.draft(), "/hel");
            assert_eq!(f.service.active.get(), 0);

            f.service.delay.set(Duration::from_millis(30));
            let service = f.service.clone();
            f.provider = Some(
                f.control
                    .application
                    .provide(Provider::contract(), move |owner, executor| {
                        let service = service.clone();
                        Box::pin(
                            async move { service.export(&executor, owner) },
                        )
                    })
                    .await
                    .unwrap(),
            );
            schedule(
                &f.control.application,
                &f.control.root,
                &f.control.state,
                &f.control.changes,
            )
            .await
            .unwrap();
            f.started().await;
            f.key(KeyCode::Tab).await;
            {
                let mut ui = f.control.state.borrow_mut();
                let mut commands = ui.commands.clone();
                for command in &mut commands {
                    command.generation += 1;
                }
                ui.set_commands(commands);
            }
            schedule(
                &f.control.application,
                &f.control.root,
                &f.control.state,
                &f.control.changes,
            )
            .await
            .unwrap();
            f.settled().await;
            assert_eq!(f.draft(), "/hel");
            {
                let ui = f.control.state.borrow();
                let projection = ui
                    .pane_ref()
                    .unwrap()
                    .completion
                    .projection
                    .as_ref()
                    .unwrap();
                assert_eq!(projection.commands[0].generation, 1);
            }
            f.key(KeyCode::Tab).await;
            assert_eq!(f.draft(), "/help ");
            f.close().await;
        })
        .await;
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn rapid_keys_commit_only_the_final_text_and_cursor(word in "[a-z]{1,16}") {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        rt.block_on(tokio::task::LocalSet::new().run_until(async {
            let f = Fixture::new().await;
            let mut command = crate::commands::builtins().remove(0);
            command.name = format!("/{word}");
            command.generation = 42;
            f.control.state.borrow_mut().set_commands(vec![command.clone()]);
            f.text("/").await;
            f.started().await;
            for c in word.chars() {
                f.key(KeyCode::Char(c)).await;
                f.key(KeyCode::Left).await;
                f.key(KeyCode::Right).await;
                tokio::task::yield_now().await;
            }
            f.settled().await;
            {
            let ui = f.control.state.borrow();
            let projection = ui.pane_ref().unwrap().completion
                .projection.as_ref().unwrap();
            assert_eq!(projection.text, format!("/{word}"));
            assert_eq!(projection.cursor, word.len() + 1);
            assert_eq!(projection.commands, vec![command]);
            assert_eq!(f.service.peak.get(), 1);
            assert_eq!(ui.action_directory.tasks.borrow().len(), 1);
            }
            f.close().await;
        }));
    }
}

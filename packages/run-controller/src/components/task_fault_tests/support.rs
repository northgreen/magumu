//! 既有策略插槽转发稳定文件存储，单次屏障精确位于 sync 前或确认前。
use super::*;
use composition_compat::{ComponentValue, Effect, Object};
use std::{cell::RefCell, time::Duration};

#[derive(Clone, Copy)]
pub(super) enum Cut {
    BeforeAppend,
    AfterSync,
}

#[derive(Clone, Default)]
pub(super) struct Gate {
    armed: Rc<RefCell<Option<Cut>>>,
    pub entered: Rc<Notify>,
    pub release: Rc<Notify>,
}
impl Gate {
    pub fn arm(&self, cut: Cut) {
        *self.armed.borrow_mut() = Some(cut);
    }
    async fn install(&self, app: &Application) {
        let gate = self.clone();
        let application = app.clone();
        app.provide(super::super::contract(), move |owner, executor| {
            let gate = gate.clone();
            let application = application.clone();
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    super::super::contract(),
                    move |_, _, mut args| {
                        let gate = gate.clone();
                        let application = application.clone();
                        Box::pin(async move {
                            let snapshot =
                                Snapshot::from_value(args.remove(0))?;
                            let message_bases = Option::<
                                std::collections::BTreeMap<String, usize>,
                            >::from_value(
                                args.remove(0)
                            )?;
                            let cut = gate.armed.borrow_mut().take();
                            if matches!(cut, Some(Cut::BeforeAppend)) {
                                gate.entered.notify_one();
                                gate.release.notified().await;
                            }
                            let scope = application
                                .scope(
                                    "fault-test.storage",
                                    vec![super::super::STORAGE.into()],
                                )
                                .await?;
                            let result = super::super::append_storage(
                                &scope.context(),
                                snapshot,
                                message_bases,
                            )
                            .await;
                            scope.close().await?;
                            if matches!(cut, Some(Cut::AfterSync)) {
                                gate.entered.notify_one();
                                gate.release.notified().await;
                            }
                            Ok(Effect::read(result.into_value()?))
                        })
                    },
                )
            })
        })
        .await
        .unwrap();
    }
}

pub(super) struct HeldModel {
    pub calls: Rc<Cell<u64>>,
    pub entered: Rc<Notify>,
    pub release: Rc<Notify>,
    review: bool,
    replacement: String,
}
impl Model for HeldModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let number = self.calls.get() + 1;
        self.calls.set(number);
        let review = request.tools.iter().any(|t| t.name == "task_review");
        let hold = if self.review { review } else { number == 2 };
        let entered = self.entered.clone();
        let release = self.release.clone();
        let replacement = self.replacement.clone();
        Box::pin(async move {
            if hold {
                entered.notify_one();
                // 故意忽略取消，模拟已接受外部调用尚在真实排空。
                release.notified().await;
                return Err(Error::Cancelled);
            }
            let (name, arguments) = if number == 1 {
                (
                    "fault.effect",
                    serde_json::json!({
                        "text": replacement,
                    }),
                )
            } else {
                ("task_complete", serde_json::json!({"summary": replacement}))
            };
            events
                .send(ModelEvent::Call(ToolCall {
                    id: format!("call-{number}"),
                    name: name.into(),
                    arguments,
                }))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

pub(super) struct Fixture {
    pub app: Application,
    pub client: Client,
    pub gate: Gate,
    pub calls: Rc<Cell<u64>>,
    pub release: Rc<Notify>,
    pub owner: Id,
    pub task: Id,
    pub evidence: String,
    _registrations: Vec<Registration>,
}
impl Fixture {
    pub async fn new(root: &Path, review: bool) -> Self {
        use proptest::{prelude::*, strategy::ValueTree};
        let mut runner = proptest::test_runner::TestRunner::default();
        let seed = any::<u64>().new_tree(&mut runner).unwrap().current();
        let evidence = format!("effect-{seed}\n");
        let app = Application::new();
        app.start().await.unwrap();
        let gate = Gate::default();
        gate.install(&app).await;
        let calls = Rc::new(Cell::new(0));
        let entered = Rc::new(Notify::new());
        let release = Rc::new(Notify::new());
        let model: Rc<dyn Model> = Rc::new(HeldModel {
            calls: calls.clone(),
            entered: entered.clone(),
            release: release.clone(),
            review,
            replacement: evidence.clone(),
        });
        let tools = Tools::in_application(app.clone());
        let registrations = vec![super::effect::register(&tools)];
        let (journal, snapshot) = Journal::open(&root.join("source")).unwrap();
        let config = super::effect::config();
        let client = start_in_application(
            app.clone(),
            config,
            BTreeMap::from([("test".into(), model)]),
            tools,
            journal,
            snapshot,
        )
        .unwrap()
        .runtime;
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Workspace,
                enabled: true,
            })
            .await
            .unwrap();
        let owner = client
            .command(Command::CreateAgent {
                name: evidence.trim().into(),
                role: "implementer".into(),
                model: "test".into(),
                workspace: root.into(),
            })
            .await
            .unwrap();
        let task = client
            .command(Command::StartTask {
                agent: owner,
                title: evidence.clone(),
                acceptance: evidence.clone(),
                budget: TaskBudget {
                    max_model_requests: Some(3),
                    ..Default::default()
                },
                blocks: vec![],
            })
            .await
            .unwrap();
        bounded(entered.notified()).await;
        assert_eq!(
            std::fs::read_to_string(root.join("effect")).unwrap(),
            evidence
        );
        client.durable_snapshot().await.unwrap();
        Self {
            app,
            client,
            gate,
            calls,
            release,
            owner,
            task,
            evidence,
            _registrations: registrations,
        }
    }
    pub async fn close(self) {
        self.gate.release.notify_one();
        self.release.notify_one();
        self.client.shutdown().await.unwrap();
        self.app.shutdown().await.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}

pub(super) async fn bounded<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(15), f)
        .await
        .unwrap()
}

pub(super) async fn wait(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    bounded(async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if predicate(&snapshot) {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
}

/// 复制已同步数据库与 WAL；保持真实持久事实及原提交代次。
/// 副本代表此切点的进程丢失，原 Actor 的后续优雅关闭无法改写副本。
pub(super) fn crash_image(root: &Path, name: &str) -> std::path::PathBuf {
    let path = root.join(name);
    let source = root.join("source");
    let before = Journal::read_latest(&source).unwrap();
    let generation = Journal::durable_generation(&source).unwrap();
    for suffix in ["", "-wal"] {
        let from = source.with_extension(format!("sqlite{suffix}"));
        if !from.exists() {
            assert_eq!(suffix, "-wal");
            continue;
        }
        let target = path.with_extension(format!("sqlite{suffix}"));
        std::fs::copy(from, target).unwrap();
    }
    assert_eq!(Journal::durable_generation(&source).unwrap(), generation);
    assert_eq!(Journal::durable_generation(&path).unwrap(), generation);
    same(&before, Journal::read_latest(&path).unwrap());
    path
}

pub(super) fn disk(root: &Path) -> Vec<Snapshot> {
    vec![Journal::read_latest(&root.join("source")).unwrap()]
}

pub(super) async fn complete(
    client: &Client,
    agent: Id,
    task: Id,
    run: Id,
    lease: u64,
) -> Result<TaskCompletion> {
    let (reply, response) = tokio::sync::oneshot::channel();
    client
        .tx
        .send(crate::coordinator::Input::CompleteTask {
            agent,
            task,
            run,
            lease,
            summary: "迟到完成".into(),
            reply,
        })
        .await
        .unwrap();
    bounded(response).await.unwrap()
}

pub(super) fn same(a: impl serde::Serialize, b: impl serde::Serialize) {
    assert_eq!(
        serde_json::to_value(a).unwrap(),
        serde_json::to_value(b).unwrap()
    );
}

/// 恢复入口启动后，durable_snapshot 和一次真实命令来回证明 Actor 已响应。
pub(super) async fn reopen(
    path: &Path,
) -> (Client, Rc<Cell<u64>>, Registration) {
    let (journal, snapshot) = Journal::open(path).unwrap();
    let calls = Rc::new(Cell::new(0));
    let model: Rc<dyn Model> = Rc::new(RecoveryModel(calls.clone()));
    let tools = Tools::default();
    let registration = super::effect::register(&tools);
    let client = start(
        super::effect::config(),
        BTreeMap::from([("test".into(), model)]),
        tools,
        journal,
        snapshot,
    )
    .unwrap()
    .runtime;
    client.durable_snapshot().await.unwrap();
    (client, calls, registration)
}

struct RecoveryModel(Rc<Cell<u64>>);
impl Model for RecoveryModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async move {
            events
                .send(ModelEvent::Call(ToolCall {
                    id: "resume-complete".into(),
                    name: "task_complete".into(),
                    arguments: serde_json::json!({"summary": "显式恢复后完成"}),
                }))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

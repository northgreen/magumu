use composition_compat::{ComponentValue, Effect, Object};
use magumu_run_controller::*;
use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

async fn stalled_journal(
    application: &Application,
    blocked: Rc<Cell<bool>>,
    entered: Rc<tokio::sync::Notify>,
    gate: CancellationToken,
) {
    application
        .provide(components::journal::contract(), move |owner, executor| {
            let (blocked, entered, gate) =
                (blocked.clone(), entered.clone(), gate.clone());
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    components::journal::contract(),
                    move |_, _, mut args| {
                        let (blocked, entered, gate) =
                            (blocked.clone(), entered.clone(), gate.clone());
                        Box::pin(async move {
                            Snapshot::from_value(args.remove(0))?;
                            if blocked.get() {
                                entered.notify_one();
                                gate.cancelled().await;
                            }
                            Ok(Effect::read(Ok::<(), Error>(()).into_value()?))
                        })
                    },
                )
            })
        })
        .await
        .unwrap();
}
#[tokio::test]
async fn stalled_checkpoint_keeps_cancel_and_snapshot_responsive_without_early_success()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 准备：真实调用链使用有门闩的结构化 Journal，写入命令必须等待回执。
            let application = Application::new();
            application.start().await.unwrap();
            let blocked = Rc::new(Cell::new(false));
            let gate = CancellationToken::new();
            let entered = Rc::new(tokio::sync::Notify::new());
            stalled_journal(
                &application,
                blocked.clone(),
                entered.clone(),
                gate.clone(),
            )
            .await;
            let tools = Tools::in_application(application.clone());
            let _builtins = tools.builtins().unwrap();
            let model = Rc::new(ScriptedModel(std::cell::RefCell::new(
                VecDeque::from([Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "write".into(),
                        name: "fs.patch".into(),
                        arguments: serde_json::json!({
                            "path": "must-not-exist",
                            "expected": "",
                            "replacement": "not authorized"
                        }),
                    }),
                    ModelEvent::Finished,
                ])]),
            ))) as Rc<dyn Model>;
            let root = tempfile::tempdir().unwrap();
            let client = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                BTreeMap::from([("test".into(), model)]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = client
                .command(Command::CreateAgent {
                    name: "writer".into(),
                    role: "implementer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let task = client
                .command(Command::CreateTask {
                    title: "wait for approval".into(),
                    acceptance: "no write".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task,
                    agent,
                    revision: 0,
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if client.snapshot().await.unwrap().tasks[&task].state
                        == TaskState::AwaitingInput
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();

            // 触发：阻塞持久化，取消和快照仍必须可响应。
            blocked.set(true);
            let control = client.clone();
            let pending = tokio::task::spawn_local(async move {
                control
                    .command(Command::CreateTask {
                        title: "pending checkpoint".into(),
                        acceptance: "do not confirm early".into(),
                        parent: None,
                        dependencies: vec![],
                    })
                    .await
            });
            tokio::time::timeout(Duration::from_secs(3), entered.notified())
                .await
                .unwrap();
            assert!(!pending.is_finished());
            let control = client.clone();
            let cancel = tokio::task::spawn_local(async move {
                control.command(Command::CancelCurrent { agent }).await
            });
            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if matches!(
                        snapshot.tasks[&task].state,
                        TaskState::Cancelling | TaskState::Cancelled
                    ) {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("Journal等待不能阻塞取消或快照读取");
            assert!(
                !cancel.is_finished(),
                "取消命令的持久化确认仍须等待checkpoint"
            );
            assert!(!root.path().join("must-not-exist").exists());

            // 回收：落盘确认后才交付所有命令，关闭所有调用作用域。
            gate.cancel();
            pending.await.unwrap().unwrap();
            cancel.await.unwrap().unwrap();
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn root_shutdown_during_checkpoint_preparation_flushes_the_final_snapshot()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            for round in 0..16 {
                // 准备：文件Journal与真实Coordinator，共享根退役流程。
                let application = Application::new();
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("shutdown.jsonl");
                let (journal, snapshot) = Journal::open(&path).unwrap();
                let client = start_in_application(
                    application.clone(),
                    AgentSettings::demo(),
                    BTreeMap::from([(
                        "demo".into(),
                        Rc::new(DemoModel) as Rc<dyn Model>,
                    )]),
                    Tools::in_application(application.clone()),
                    journal,
                    snapshot,
                )
                .unwrap()
                .client;
                client.snapshot().await.unwrap();
                // 排空启动检查点，后面观察到的短Scope必须属于本次命令。
                client
                    .command(Command::CreateTask {
                        title: "startup barrier".into(),
                        acceptance: "confirmed".into(),
                        parent: None,
                        dependencies: vec![],
                    })
                    .await
                    .unwrap();
                let confirmed = Journal::read_latest(&path).unwrap();
                let generation = Journal::durable_generation(&path).unwrap();
                let mut events = client.subscribe();
                let control = client.clone();
                let pending = tokio::task::spawn_local(async move {
                    control
                        .command(Command::CreateTask {
                            title: "accepted before shutdown".into(),
                            acceptance: "must reach disk".into(),
                            parent: None,
                            dependencies: vec![],
                        })
                        .await
                });

                // 触发：在泵创建短Scope时关闭根，不能等命令确认后才关闭。
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        let status = application.status().await.unwrap();
                        if status.fibers.iter().any(|fiber| {
                            fiber.name == "journal.checkpoint"
                                || fiber.name == "journal.append"
                        }) {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("必须观察到真实检查点短Scope");
                tokio::time::timeout(
                    Duration::from_secs(5),
                    application.shutdown(),
                )
                .await
                .unwrap()
                .unwrap_or_else(|error| panic!("round {round}: {error}"));
                let _ = pending.await.unwrap();

                // 断言：Closed事件有持久化回执，最终序号与文件一致且能重新加锁。
                let mut closed_sequence = None;
                while let Ok(event) = events.try_recv() {
                    if matches!(event.kind, EventKind::Closed) {
                        assert!(closed_sequence.is_none());
                        closed_sequence = Some(event.sequence);
                    }
                }
                let final_snapshot = Journal::read_latest(&path).unwrap();
                assert_eq!(Some(final_snapshot.sequence), closed_sequence);
                assert!(
                    final_snapshot.tasks.values().any(|task| {
                        task.title == "accepted before shutdown"
                    })
                );
                // 原任务提交与关闭提交各一次，持久代次揭示重复写入。
                assert!(confirmed.sequence < final_snapshot.sequence);
                assert_eq!(
                    Journal::durable_generation(&path).unwrap(),
                    generation + 2,
                );
                assert_eq!(
                    final_snapshot
                        .tasks
                        .values()
                        .filter(|task| {
                            task.title == "accepted before shutdown"
                        })
                        .count(),
                    1,
                );
                assert_eq!(application.executor().live_endpoints(), 0);
                let (reopened, recovered) = Journal::open(&path).unwrap();
                assert_eq!(recovered.sequence, final_snapshot.sequence);
                drop(reopened);
            }
        })
        .await;
}

#[tokio::test]
async fn long_snapshot_root_retire_flushes_closed_and_releases_storage() {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 准备：文件Journal与完整长历史，写入仍经真实组件及有序泵。
            let application = Application::new();
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("long-shutdown.jsonl");
            let (journal, mut snapshot) = Journal::open(&path).unwrap();
            let content = "let value = \"中文历史\";\n".repeat(48_800);
            snapshot.sessions.insert(
                1,
                Session {
                    id: 1,
                    messages: vec![Message::text("assistant", content.clone())],
                    summaries: vec![],
                    context_tokens: 0,
                    context_revision: 0,
                    recovery: RecoveryState::default(),
                },
            );
            let client = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(application.clone()),
                journal,
                snapshot,
            )
            .unwrap()
            .client;
            client
                .command(Command::CreateTask {
                    title: "long history barrier".into(),
                    acceptance: "durable".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            let confirmed = Journal::read_latest(&path).unwrap();
            let generation = Journal::durable_generation(&path).unwrap();
            let mut events = client.subscribe();

            // 触发：与TUI退出相同，根取消后退役，不能靠延长5秒退役窗口。
            application.request_shutdown();
            application.shutdown().await.unwrap();

            // 断言：Closed落盘确认、原文完整、序号唯一、文件锁与端点释放。
            let closed: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
                .filter(|event| matches!(event.kind, EventKind::Closed))
                .collect();
            assert_eq!(closed.len(), 1, "关闭事件须在落盘后发布一次");
            let closed = &closed[0];
            let final_snapshot = Journal::read_latest(&path).unwrap();
            assert!(confirmed.sequence < final_snapshot.sequence);
            assert_eq!(final_snapshot.sequence, closed.sequence);
            assert_eq!(
                Journal::durable_generation(&path).unwrap(),
                generation + 1,
            );
            assert_eq!(
                final_snapshot.sessions[&1].messages[0].content,
                content
            );
            let (reopened, recovered) = Journal::open(&path).unwrap();
            assert_eq!(recovered.sequence, closed.sequence);
            assert_eq!(recovered.sessions[&1].messages[0].content, content);
            assert_eq!(application.executor().live_endpoints(), 0);
            drop(reopened);
        })
        .await;
}

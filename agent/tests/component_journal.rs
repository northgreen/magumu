use composition_compat::{ComponentValue, Effect, Object};
use next_agent::*;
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
            let (blocked, entered, gate) = (blocked.clone(), entered.clone(), gate.clone());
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
async fn stalled_checkpoint_keeps_cancel_and_snapshot_responsive_without_early_success() {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 准备：真实调用链使用有门闩的结构化 Journal，写入命令必须等待回执。
            let application = Application::new();
            application.start().await.unwrap();
            let blocked = Rc::new(Cell::new(false));
            let gate = CancellationToken::new();
            let entered = Rc::new(tokio::sync::Notify::new());
            stalled_journal(&application, blocked.clone(), entered.clone(), gate.clone()).await;
            let tools = Tools::in_application(application.clone());
            let _builtins = tools.builtins().unwrap();
            let model = Rc::new(ScriptedModel(std::cell::RefCell::new(VecDeque::from([
                Ok(vec![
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
                ]),
            ])))) as Rc<dyn Model>;
            let root = tempfile::tempdir().unwrap();
            let client = start_in_application(
                application.clone(),
                Config::demo(),
                BTreeMap::from([("test".into(), model)]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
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

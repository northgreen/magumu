//! 两个真实Run同时请求相同工具，验证agent字段策略隔离与YOLO拒绝优先。
use magumu_agent::{permission::*, *};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

struct ConcurrentModel {
    started: Rc<Cell<usize>>,
    ready: Rc<Notify>,
}
impl Model for ConcurrentModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let started = self.started.clone();
        let ready = self.ready.clone();
        Box::pin(async move {
            if request
                .messages
                .iter()
                .any(|message| message.role == "tool")
            {
                events
                    .send(ModelEvent::Text("done".into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            } else {
                started.set(started.get() + 1);
                if started.get() == 2 {
                    ready.notify_waiters();
                } else {
                    tokio::select! {
                        _ = ready.notified() => {},
                        _ = cancel.cancelled() => return Err(Error::Cancelled),
                    }
                }
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: "same-call".into(),
                        name: "test.isolated".into(),
                        arguments: json!({"flag":"blocked"}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}
struct EffectCounter(Rc<RefCell<Vec<Id>>>);
impl Tool for EffectCounter {
    fn execute(
        &self,
        context: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        self.0.borrow_mut().push(context.agent);
        Box::pin(async { Ok(json!({"effect":true})) })
    }
}
#[tokio::test]
async fn concurrent_agents_do_not_share_a_local_field_denial() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let effects = Rc::new(RefCell::new(Vec::new()));
            let started = Rc::new(Cell::new(0));
            let tools = Tools::default();
            let _registration = tools
                .register(
                    ToolSpec {
                        name: "test.isolated".into(),
                        description: "具有可观察副作用的隔离测试工具".into(),
                        input: json!({
                            "type":"object",
                            "properties":{"flag":{"type":"string"}},
                            "required":["flag"],
                            "additionalProperties":false,
                        }),
                        output: json!({"type":"object"}),
                        default_policy: None,
                        generation: 0,
                        permission: Permission::Write,
                        parallel: false,
                    },
                    EffectCounter(effects.clone()),
                )
                .unwrap();
            let model = ConcurrentModel {
                started: started.clone(),
                ready: Rc::new(Notify::new()),
            };
            let mut config = Config::demo();
            config.agent.capabilities.push(capability::Definition {
                name: "user.isolated".into(),
                description: "字段授权隔离能力".into(),
                members: vec![capability::Member::Tool("test.isolated".into())],
            });
            config.agent.roles[0]
                .capabilities
                .push("user.isolated".into());
            let client = start(
                config,
                BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let mut agents = Vec::new();
            for name in ["denied", "allowed"] {
                let workspace = root.path().join(name);
                std::fs::create_dir(&workspace).unwrap();
                agents.push(
                    client
                        .command(Command::CreateAgent {
                            name: name.into(),
                            role: "implementer".into(),
                            model: "test".into(),
                            workspace,
                        })
                        .await
                        .unwrap(),
                );
            }
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            client
                .command(Command::ReplacePermissions {
                    scope: ApprovalScope::Agent(agents[0]),
                    rules: vec![Rule {
                        id: "local-deny".into(),
                        tool: "test.isolated".into(),
                        effect: Effect::ConditionalDeny,
                        condition: Some(Condition::All(vec![Field {
                            path: vec!["arguments".into(), "flag".into()],
                            normalize_path: false,
                            test: FieldTest::Eq(Scalar::String("blocked".into())),
                        }])),
                    }],
                })
                .await
                .unwrap();
            let mut tasks = Vec::new();
            for &agent in &agents {
                let task = client
                    .command(Command::CreateTask {
                        title: "同时调用".into(),
                        acceptance: "只允许一个agent产生副作用".into(),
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
                tasks.push(task);
            }
            let state = tokio::time::timeout(Duration::from_secs(10), async {
                let mut events = client.subscribe();
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if tasks
                        .iter()
                        .all(|task| snapshot.tasks[task].state == TaskState::AwaitingReview)
                    {
                        break snapshot;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            assert_eq!(started.get(), 2);
            assert_eq!(*effects.borrow(), vec![agents[1]]);
            assert!(state.approval.audit.iter().any(|audit| {
                audit.agent == agents[0] && audit.source == "agent" && audit.decision == "deny"
            }));
            assert!(state.approval.audit.iter().any(|audit| {
                audit.agent == agents[1] && audit.source == "yolo" && audit.decision == "allow"
            }));
            assert!(state.interactions.is_empty());
            client.shutdown().await.unwrap();
        })
        .await;
}

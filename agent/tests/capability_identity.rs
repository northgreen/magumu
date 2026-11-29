//! Run已见工具换代后，旧请求及后续请求都无法转到同名新实现。
use magumu_agent::*;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

struct Counter(Rc<Cell<usize>>);
impl Tool for Counter {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Ok(json!({"executed": true})) })
    }
}
fn spec() -> ToolSpec {
    ToolSpec {
        name: "test.same".into(),
        description: "同名换代验证".into(),
        input: json!({"type": "object", "additionalProperties": false}),
        output: json!({"type": "object"}),
        generation: 0,
        default_policy: None,
        permission: Permission::Read,
        parallel: true,
    }
}
struct ReplacingModel {
    tools: Tools,
    registration: Rc<RefCell<Option<Registration>>>,
    effects: Rc<Cell<usize>>,
    observed: Rc<RefCell<Vec<Vec<ToolSpec>>>>,
}
impl Model for ReplacingModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let (tools, registration, effects, observed) = (
            self.tools.clone(),
            self.registration.clone(),
            self.effects.clone(),
            self.observed.clone(),
        );
        Box::pin(async move {
            let first = observed.borrow().is_empty();
            observed.borrow_mut().push(request.tools);
            if first {
                drop(registration.borrow_mut().take());
                *registration.borrow_mut() = Some(tools.register(spec(), Counter(effects))?);
                tools.ready().await?;
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: "stale".into(),
                        name: "test.same".into(),
                        arguments: json!({}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            } else {
                events
                    .send(ModelEvent::Text("旧身份被拒绝".into()))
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
#[tokio::test]
async fn inflight_run_never_transfers_to_new_same_named_tool() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let effects = Rc::new(Cell::new(0));
                let tools = Tools::default();
                let registration = Rc::new(RefCell::new(Some(
                    tools.register(spec(), Counter(effects.clone())).unwrap(),
                )));
                let observed = Rc::new(RefCell::new(Vec::new()));
                let model = ReplacingModel {
                    tools: tools.clone(),
                    registration: registration.clone(),
                    effects: effects.clone(),
                    observed: observed.clone(),
                };
                let mut config = Config::demo();
                config.roles[0].tools.clear();
                config.roles[0].capabilities = vec!["user.same".into()];
                config.capabilities = vec![capability::Definition {
                    name: "user.same".into(),
                    description: "身份测试".into(),
                    members: vec![capability::Member::Tool("test.same".into())],
                }];
                let client = start(
                    config,
                    BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)]),
                    tools.clone(),
                    Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap();
                let agent = client
                    .command(Command::CreateAgent {
                        name: "换代".into(),
                        role: "implementer".into(),
                        model: "test".into(),
                        workspace: root.path().into(),
                    })
                    .await
                    .unwrap();
                let task = client
                    .command(Command::CreateTask {
                        title: "固定工具身份".into(),
                        acceptance: "副作用为零".into(),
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
                let mut events = client.subscribe();
                let snapshot = loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if matches!(
                        snapshot.tasks[&task].state,
                        TaskState::AwaitingReview | TaskState::Failed
                    ) {
                        break snapshot;
                    }
                    events.recv().await.unwrap();
                };
                assert_eq!(
                    snapshot.tasks[&task].state,
                    TaskState::AwaitingReview,
                    "{:?}",
                    snapshot.tasks[&task].error
                );
                assert_eq!(effects.get(), 0);
                {
                    let observed = observed.borrow();
                    assert_eq!(observed.len(), 2);
                    assert_eq!(observed[0].len(), 1);
                    assert!(observed[1].is_empty());
                    assert_ne!(observed[0][0].generation, tools.snapshot()[0].generation);
                }
                assert!(matches!(
                    &snapshot.tools[0].error,
                    Some(Error::ToolUnavailable(_))
                ));
                drop(registration.borrow_mut().take());
                client.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

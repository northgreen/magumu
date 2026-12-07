//! 模型经真实工具链完成创建、分配、开始，保持冻结权限。
use magumu_run_controller::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};

struct ManagingModel {
    stage: Cell<usize>,
    calls: Cell<usize>,
    nested_started: Cell<bool>,
    nested: Rc<Cell<Id>>,
    owner: Rc<Cell<Id>>,
    created: Rc<Cell<Id>>,
}
impl Model for ManagingModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let review = request.tools.iter().any(|t| t.name == "task_review");
        let task = request.tools.iter().any(|t| t.name == "task_complete");
        let (name, arguments) = if review {
            (
                "task_review",
                serde_json::json!({"accepted": true,
                "reason": "核对真实成果"}),
            )
        } else if task && !self.nested_started.replace(true) {
            (
                "task.manage",
                serde_json::json!({"action": "create",
                "title": "继承天花板的委派", "acceptance": "保留真实来源Run"}),
            )
        } else if task {
            if self.nested.get() == 0 {
                let result = request
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "tool")
                    .unwrap();
                let start = result.content.find('{').unwrap();
                let value: serde_json::Value =
                    serde_json::from_str(&result.content[start..]).unwrap();
                assert_eq!(value["ok"], true, "{value}");
                self.nested.set(value["result"]["task"].as_u64().unwrap());
            }
            (
                "task_complete",
                serde_json::json!({"summary": "子任务执行完成"}),
            )
        } else {
            let stage = self.stage.get();
            self.stage.set(stage + 1);
            if stage == 1 {
                let result = request
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "tool")
                    .unwrap();
                let start = result.content.find('{').unwrap();
                let value: serde_json::Value =
                    serde_json::from_str(&result.content[start..]).unwrap();
                assert_eq!(value["ok"], true, "{value}");
                self.created.set(value["result"]["task"].as_u64().unwrap());
            }
            match stage {
                0 => (
                    "task.manage",
                    serde_json::json!({"action": "create",
                    "title": "模型创建", "acceptance": "真实任务"}),
                ),
                1 => (
                    "task.manage",
                    serde_json::json!({"action": "assign",
                    "task": self.created.get(), "revision": 0,
                    "agent": self.owner.get()}),
                ),
                2 => (
                    "task.manage",
                    serde_json::json!({"action": "start",
                    "task": self.created.get(), "revision": 1}),
                ),
                _ => ("", serde_json::Value::Null),
            }
        };
        let call = self.calls.get();
        self.calls.set(call + 1);
        Box::pin(async move {
            if name.is_empty() {
                events
                    .send(ModelEvent::Text("管理入口已完成".into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            } else {
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: format!("manage-{call}"),
                        name: name.into(),
                        arguments,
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

#[tokio::test]
async fn model_can_create_assign_start_from_conversation_without_client_access()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let owner = Rc::new(Cell::new(0));
            let created = Rc::new(Cell::new(0));
            let nested = Rc::new(Cell::new(0));
            let model: Rc<dyn Model> = Rc::new(ManagingModel {
                stage: Cell::new(0),
                calls: Cell::new(0),
                nested_started: Cell::new(false),
                nested: nested.clone(),
                owner: owner.clone(),
                created: created.clone(),
            });
            let mut config = AgentSettings::demo();
            config.context_limit = 1_000_000;
            let tools = Tools::default();
            let _registrations = tools
                .builtins_with_attachments(AttachmentStore::new(
                    root.path().join("attachments"),
                ))
                .unwrap();
            let client = start(
                config,
                BTreeMap::from([("test".into(), model)]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = client
                .command(Command::CreateAgent {
                    name: "管理者".into(),
                    role: "implementer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            owner.set(agent);
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            let turn = client
                .command(Command::SendMessage {
                    agent,
                    text: "创建分配再开始".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let mut events = client.subscribe();
            let snapshot =
                tokio::time::timeout(Duration::from_secs(20), async {
                    loop {
                        let snapshot = client.snapshot().await.unwrap();
                        if created.get() != 0
                            && snapshot.tasks[&created.get()].state
                                == TaskState::Completed
                        {
                            break snapshot;
                        }
                        events.recv().await.unwrap();
                    }
                })
                .await
                .unwrap();
            assert_eq!(
                snapshot.turns[&turn].execution.state,
                TaskState::Completed
            );
            let task = &snapshot.tasks[&created.get()];
            assert_eq!(task.assigned, Some(agent));
            assert_eq!(task.attempts.len(), 1);
            assert!(task.authority.is_some());
            assert!(task.ceiling.is_some());
            assert_eq!(
                snapshot.task_metadata(task.id).unwrap().creator,
                Some(agent)
            );
            assert!(
                snapshot
                    .tools
                    .iter()
                    .filter(|tool| tool.name == "task.manage")
                    .all(|tool| tool.error.is_none())
            );
            assert_eq!(
                snapshot
                    .tools
                    .iter()
                    .filter(|tool| tool.name == "task.manage")
                    .count(),
                4
            );
            let child = nested.get();
            assert_ne!(child, 0);
            assert_eq!(snapshot.tasks[&child].parent, Some(task.id));
            assert!(
                snapshot.tasks[&child]
                    .handoff_ceilings
                    .keys()
                    .all(|source| snapshot.runs.contains_key(source))
            );
            client
                .command(Command::AssignTask {
                    task: child,
                    agent,
                    revision: snapshot.tasks[&child].revision,
                })
                .await
                .unwrap();
            let snapshot = client.snapshot().await.unwrap();
            client
                .command(Command::StartAssignedTask {
                    task: child,
                    revision: snapshot.tasks[&child].revision,
                })
                .await
                .unwrap();
            let mut events = client.subscribe();
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if snapshot.tasks[&child].state == TaskState::Completed {
                        assert_eq!(snapshot.tasks[&child].attempts.len(), 1);
                        assert!(
                            snapshot
                                .tools
                                .iter()
                                .filter(|tool| tool.run
                                    == snapshot.tasks[&child].attempts[0])
                                .all(|tool| tool.error.is_none())
                        );
                        break;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            client.shutdown().await.unwrap();
        })
        .await;
}

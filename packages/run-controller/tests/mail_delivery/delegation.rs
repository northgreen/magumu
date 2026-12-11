use super::*;
use std::cell::Cell;

fn delegator(target: Rc<Cell<Id>>, explicit: bool) -> Rc<ProbeModel> {
    ProbeModel::new(false, move |_, index| {
        if index == 0 {
            vec![call(
                "agent.delegate",
                serde_json::json!({
                    "agent": target.get(), "title": "delegated-work",
                    "acceptance": "verify-source-and-authority",
                }),
            )]
        } else if explicit {
            vec![call(
                "task_complete",
                serde_json::json!({
                    "summary": "parent-finished",
                }),
            )]
        } else {
            vec![ModelEvent::Text("delegation-finished".into())]
        }
    })
}

async fn begin(client: &Client, agent: Id, explicit: bool) -> Id {
    if explicit {
        client
            .command(Command::StartTask {
                agent,
                title: "explicit-parent".into(),
                acceptance: "delegate-preserves-parent".into(),
                budget: TaskBudget::default(),
                blocks: vec![],
            })
            .await
            .unwrap()
    } else {
        client
            .command(Command::SendMessage {
                agent,
                text: "ordinary-parent".into(),
                blocks: vec![],
            })
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn conversation_and_explicit_task_delegation_preserve_source_and_ceiling()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            for explicit in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join("delegation.jsonl");
                let (journal, snapshot) = Journal::open(&path).unwrap();
                let target = Rc::new(Cell::new(0));
                let child = ProbeModel::new(true, |_, _| {
                    vec![call(
                        "task_complete",
                        serde_json::json!({"summary": "child-done"}),
                    )]
                });
                let client = start_client(
                    config(),
                    BTreeMap::from([
                        (
                            "parent".into(),
                            delegator(target.clone(), explicit)
                                as Rc<dyn Model>,
                        ),
                        ("child".into(), child.clone() as Rc<dyn Model>),
                    ]),
                    journal,
                    snapshot,
                );
                let from = add(&client, "sender", "parent", root.path()).await;
                let to = add(&client, "receiver", "child", root.path()).await;
                target.set(to);
                client
                    .command(Command::SetYolo {
                        scope: ApprovalScope::Workspace,
                        enabled: true,
                    })
                    .await
                    .unwrap();
                let source = begin(&client, from, explicit).await;
                child.wait_entered().await;
                let held = client.durable_snapshot().await.unwrap();
                let task = held
                    .tasks
                    .values()
                    .find(|task| task.title == "delegated-work")
                    .expect("委派须实际创建并分配任务");
                let id = task.id;
                assert_eq!(task.assigned, Some(to));
                assert_eq!(task.parent, explicit.then_some(source));
                assert!(
                    task.authority
                        .as_ref()
                        .unwrap()
                        .contains(&"test.effect".into())
                );
                assert!(task.ceiling.as_ref().unwrap().manage);
                let source_run =
                    held.task_metadata[&id].delegated_from.unwrap();
                assert_eq!(held.runs[&source_run].task, source);
                assert_eq!(held.runs[&source_run].agent, from);
                assert_eq!(held.task_metadata[&id].creator, Some(from));
                assert_eq!(task.attempts.len(), 1);
                child.release.notify_one();
                let finished = wait(&client, |s| {
                    s.tasks[&id].state == TaskState::AwaitingReview
                        && done(s, from)
                })
                .await;
                assert!(
                    finished
                        .tools
                        .iter()
                        .filter(|tool| { tool.name == "agent.delegate" })
                        .all(|tool| tool.error.is_none())
                );
                assert!(finished.tasks[&id].completion.is_some());
                client.shutdown().await.unwrap();
                let (_, recovered) = Journal::open(&path).unwrap();
                assert_eq!(
                    recovered.task_metadata[&id].delegated_from,
                    Some(source_run)
                );
                assert!(recovered.tasks[&id].ceiling.is_some());
                assert_eq!(
                    recovered.tasks[&id].parent,
                    explicit.then_some(source)
                );
            }
        })
        .await;
}

struct Effect(Rc<Cell<usize>>);
impl Tool for Effect {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Ok(serde_json::json!({"called": true})) })
    }
}

#[tokio::test]
async fn turn_delegation_rechecks_source_role_before_real_tool_callback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let target = Rc::new(Cell::new(0));
            let calls = Rc::new(Cell::new(0));
            let child = ProbeModel::new(true, |_, index| {
                if index == 0 {
                    vec![call("test.effect", serde_json::json!({}))]
                } else {
                    vec![call(
                        "task_complete",
                        serde_json::json!({
                            "summary": "checked-revocation",
                        }),
                    )]
                }
            });
            let tools = Tools::default();
            let _registration = tools
                .register(
                    ToolSpec {
                        name: "test.effect".into(),
                        description: "count-call".into(),
                        input: serde_json::json!({"type": "object"}),
                        output: serde_json::json!({"type": "object"}),
                        generation: 0,
                        permission: Permission::Read,
                        parallel: false,
                        default_policy: None,
                    },
                    Effect(calls.clone()),
                )
                .unwrap();
            let client = start(
                config(),
                BTreeMap::from([
                    (
                        "parent".into(),
                        delegator(target.clone(), false) as Rc<dyn Model>,
                    ),
                    ("child".into(), child.clone() as Rc<dyn Model>),
                ]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let from = add(&client, "sender", "parent", root.path()).await;
            let to = add(&client, "receiver", "child", root.path()).await;
            target.set(to);
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            begin(&client, from, false).await;
            child.wait_entered().await;
            let snapshot = client.snapshot().await.unwrap();
            let id = snapshot
                .tasks
                .values()
                .find(|task| task.title == "delegated-work")
                .unwrap()
                .id;
            let mut role = snapshot.roles["sender"].clone();
            role.tools.retain(|tool| tool != "test.effect");
            client.command(Command::UpdateRole(role)).await.unwrap();
            child.release.notify_one();
            let finished = wait(&client, |s| {
                s.tasks[&id].state == TaskState::AwaitingReview
            })
            .await;
            assert_eq!(calls.get(), 0);
            let effect = finished
                .tools
                .iter()
                .find(|tool| tool.name == "test.effect")
                .expect("须记录实际尝试的工具拒绝");
            assert!(
                matches!(
                    effect.error,
                    Some(Error::PermissionRejected(_))
                        | Some(Error::PermissionDenied(_))
                ),
                "{:?}",
                effect.error
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

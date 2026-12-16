//! 真实组件入口验收：字段拒绝覆盖全部工具及特殊管理分支。
#[path = "unified_permissions/role_recovery.rs"]
mod role_recovery;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use magumu_run_controller::{permission::*, *};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn deny(tool: &str) -> Rule {
    Rule {
        id: format!("deny-{tool}"),
        tool: tool.into(),
        effect: Effect::Deny,
        condition: None,
    }
}
async fn create(client: &Client, root: &std::path::Path) -> Id {
    client
        .command(Command::CreateAgent {
            name: "test".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}
async fn run(client: &Client, agent: Id) -> Id {
    client
        .command(Command::SendMessage {
            agent,
            text: "权限运行验证".into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}
async fn wait(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if predicate(&snapshot) {
                return snapshot;
            }
            if let Some(task) = snapshot
                .executions()
                .find(|task| task.state == TaskState::Failed)
            {
                panic!("权限验收任务提前失败：{:?}", task.error);
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}
fn scripted(call: ToolCall) -> Rc<dyn Model> {
    Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
        Ok(vec![ModelEvent::Call(call), ModelEvent::Finished]),
        Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
    ]))))
}
fn patch() -> ToolCall {
    ToolCall {
        id: "patch".into(),
        name: "fs.patch".into(),
        arguments: json!({"path":"a", "expected":"before", "replacement":"after"}),
    }
}
struct AllTools(Cell<bool>);
struct Counter(Rc<Cell<usize>>);
impl Tool for Counter {
    fn execute(&self, _: ToolContext, _: Value) -> LocalFuture<Result<Value>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Ok(json!({"counted": true})) })
    }
}

#[tokio::test]
async fn tool_default_denies_before_effect_and_user_override_allows_once() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let effects = Rc::new(Cell::new(0));
            let tools = Tools::default();
            let registration = tools
                .register(
                    ToolSpec {
                        name: "test.counter".into(),
                        description: "受管计数".into(),
                        input: json!({"type":"object"}),
                        output: json!({"type":"object"}),
                        generation: 0,
                        permission: Permission::Read,
                        parallel: true,
                        default_policy: Some(vec![deny("test.counter")]),
                    },
                    Counter(effects.clone()),
                )
                .unwrap();
            let call = ToolCall {
                id: "count".into(),
                name: "test.counter".into(),
                arguments: json!({}),
            };
            let script = ScriptedModel(RefCell::new(VecDeque::from([
                Ok(vec![ModelEvent::Call(call.clone()), ModelEvent::Finished]),
                Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
                Ok(vec![ModelEvent::Call(call), ModelEvent::Finished]),
                Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
            ])));
            let mut config = AgentSettings::demo();
            config.roles[0].tools.push("test.counter".into());
            let client = start(
                config,
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(script) as Rc<dyn Model>,
                )]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = create(&client, dir.path()).await;
            let first = run(&client, agent).await;
            let denied = wait(&client, |s| {
                s.turns[&first].execution.state == TaskState::Completed
            })
            .await;
            assert_eq!(effects.get(), 0);
            assert!(
                denied
                    .approval
                    .audit
                    .iter()
                    .any(|a| a.source == "tool" && a.decision == "deny")
            );
            let mut allow = deny("test.counter");
            allow.effect = Effect::Allow;
            client
                .command(Command::ReplacePermissions {
                    scope: ApprovalScope::Workspace,
                    rules: vec![allow],
                })
                .await
                .unwrap();
            let second = run(&client, agent).await;
            wait(&client, |s| {
                s.turns[&second].execution.state == TaskState::Completed
            })
            .await;
            assert_eq!(effects.get(), 1);
            client.shutdown().await.unwrap();
            drop(registration);
        })
        .await;
}
impl Model for AllTools {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = !self.0.replace(true);
        Box::pin(async move {
            if first {
                for spec in request.tools {
                    let calls = match spec.name.as_str() {
                        "send" => spec.input["oneOf"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|branch| {
                                let arguments = sample(branch);
                                let kind = arguments["target"]["kind"]
                                    .as_str()
                                    .unwrap();
                                (format!("send:{kind}"), arguments)
                            })
                            .collect(),
                        _ => vec![(spec.name.clone(), sample(&spec.input))],
                    };
                    for (id, arguments) in calls {
                        events
                            .send(ModelEvent::Call(ToolCall {
                                id,
                                name: spec.name.clone(),
                                arguments,
                            }))
                            .await
                            .map_err(|_| Error::Cancelled)?;
                    }
                }
            } else {
                events
                    .send(ModelEvent::Text("done".into()))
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
fn sample(schema: &Value) -> Value {
    if let Some(value) = schema.get("const") {
        return value.clone();
    }
    if let Some(value) = schema.get("enum").and_then(|v| v.get(0)) {
        return value.clone();
    }
    for kind in ["oneOf", "anyOf"] {
        if let Some(branch) = schema.get(kind).and_then(|v| v.get(0)) {
            return sample(branch);
        }
    }
    match schema["type"].as_str().unwrap_or("object") {
        "object" => {
            let mut object = serde_json::Map::new();
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap();
                object.insert(key.into(), sample(&schema["properties"][key]));
            }
            Value::Object(object)
        }
        "array" => Value::Array(
            (0..schema["minItems"].as_u64().unwrap_or(0))
                .map(|_| sample(&schema["items"]))
                .collect(),
        ),
        "integer" | "number" => {
            schema.get("minimum").cloned().unwrap_or(json!(1))
        }
        "boolean" => json!(false),
        "null" => Value::Null,
        _ => json!("x"),
    }
}
#[tokio::test]
async fn every_turn_available_entry_is_reviewed_even_with_yolo() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let tools = Tools::default();
            let _registrations = tools.builtins().unwrap();
            let mut config = AgentSettings::demo();
            // 本场景同时声明全部内置工具，独立验证每个入口均受字段规则约束。
            // 预算边界由context测试覆盖，此处保留全部工具及其完整Schema。
            config.context_limit = 131072;
            let expected = config.roles[0].tools.clone();
            config.permissions =
                expected.iter().map(|tool| deny(tool)).collect();
            let client = start(
                config,
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(AllTools(Cell::new(false))) as Rc<dyn Model>,
                )]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = create(&client, dir.path()).await;
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            let task = run(&client, agent).await;
            let snapshot = wait(&client, |s| {
                s.turns[&task].execution.state == TaskState::Completed
            })
            .await;
            assert_eq!(snapshot.agents.len(), 1);
            assert!(snapshot.tasks.is_empty());
            assert_eq!(snapshot.turns.len(), 1);
            assert!(snapshot.lua_tools.is_empty());
            assert!(snapshot.interactions.is_empty());
            assert!(snapshot.runs.values().any(|run| !run.requests.is_empty()));
            for name in expected {
                if name == "agent.handoff" {
                    // 普通Turn没有交接入口；显式Task及强行调用的拒绝另有回归。
                    assert!(snapshot.runs.values().all(|run| {
                        run.requests.iter().all(|request| {
                            request.tools.iter().all(|tool| tool.name != name)
                        })
                    }));
                    assert!(
                        snapshot.tools.iter().all(|tool| tool.name != name)
                    );
                    continue;
                }
                assert!(
                    snapshot
                        .approval
                        .audit
                        .iter()
                        .any(|a| a.tool == name && a.decision == "deny"),
                    "audit {name}"
                );
                let projected_id = match name.as_str() {
                    "agent.ask" => Some("send:User"),
                    "agent.send" => Some("send:Agent"),
                    "group.send" => Some("send:Group"),
                    _ => None,
                };
                assert!(
                    snapshot.tools.iter().any(|t| (t.name == name
                        || projected_id == Some(t.id.as_str()))
                        && matches!(
                            &t.error,
                            Some(Error::PermissionRejected(PermissionDenied {
                                kind: DenialKind::FieldRule,
                                ..
                            }))
                        )),
                    "typed denial {name}"
                );
            }
            client.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn pending_approval_revocation_is_typed_and_durable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("a"), "before").unwrap();
            let path = dir.path().join("journal.jsonl");
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let tools = Tools::default();
            let _registrations = tools.builtins().unwrap();
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([("test".into(), scripted(patch()))]),
                tools,
                journal,
                snapshot,
            )
            .unwrap()
            .client;
            let agent = create(&client, dir.path()).await;
            let task = run(&client, agent).await;
            wait(&client, |s| {
                s.turns[&task].execution.state == TaskState::AwaitingInput
            })
            .await;
            client
                .command(Command::ReplacePermissions {
                    scope: ApprovalScope::Agent(agent),
                    rules: vec![deny("fs.patch")],
                })
                .await
                .unwrap();
            let snapshot = wait(&client, |s| {
                s.turns[&task].execution.state == TaskState::Completed
            })
            .await;
            assert_eq!(
                std::fs::read_to_string(dir.path().join("a")).unwrap(),
                "before"
            );
            assert!(snapshot.tools.iter().any(|tool| {
                matches!(&tool.error,
                    Some(Error::PermissionRejected(PermissionDenied {
                        kind: DenialKind::FieldRule,
                        rule: Some(id),
                        ..
                    })) if id == "deny-fs.patch"
                )
            }));
            let revision = snapshot.approval.revision;
            client.shutdown().await.unwrap();
            let (journal, restored) = Journal::open(&path).unwrap();
            assert_eq!(restored.approval.revision, revision);
            assert_eq!(restored.approval.agents[&agent].permissions.len(), 1);
            assert!(restored.approval.audit.iter().any(|audit| {
                audit.tool == "fs.patch" && audit.decision == "deny"
            }));
            let tools = Tools::default();
            let _restored_registrations = tools.builtins().unwrap();
            let reopened = start(
                AgentSettings::demo(),
                BTreeMap::from([("test".into(), scripted(patch()))]),
                tools,
                journal,
                restored,
            )
            .unwrap()
            .client;
            let next = run(&reopened, agent).await;
            let state = wait(&reopened, |s| {
                s.turns[&next].execution.state == TaskState::Completed
            })
            .await;
            assert_eq!(state.approval.revision, revision);
            assert_eq!(
                std::fs::read_to_string(dir.path().join("a")).unwrap(),
                "before"
            );
            assert!(
                state
                    .interactions
                    .values()
                    .all(|i| i.expired || i.answer.is_some())
            );
            reopened.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn read_and_trusted_ctx_are_audited_and_agent_scope_overrides_user_rules()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("a"), "before").unwrap();
            let app = Application::new();
            // 先创建应用根作用域，再安装工具提供者。
            app.start().await.unwrap();
            let attachments = tool_provider::install(&app, dir.path()).await;
            let tools = Tools::in_application(app.clone());
            let _registrations =
                tools.builtins_with_attachments(attachments).unwrap();
            let mut config = AgentSettings::demo();
            config.permissions = vec![deny("fs.read")];
            let client = start_in_application(
                app.clone(),
                config,
                BTreeMap::from([(
                    "test".into(),
                    scripted(ToolCall {
                        id: "read".into(),
                        name: "fs.read".into(),
                        arguments: json!({"path":"a"}),
                    }),
                )]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = create(&client, dir.path()).await;
            let mut allow = deny("fs.read");
            allow.effect = Effect::Allow;
            client
                .command(Command::ReplacePermissions {
                    scope: ApprovalScope::Agent(agent),
                    rules: vec![allow],
                })
                .await
                .unwrap();
            let task = run(&client, agent).await;
            let snapshot = wait(&client, |s| {
                s.turns[&task].execution.state == TaskState::Completed
            })
            .await;
            assert!(
                snapshot
                    .tools
                    .iter()
                    .any(|t| t.name == "fs.read" && t.error.is_none())
            );
            assert!(
                snapshot.approval.audit.iter().any(|a| a.tool == "fs.read"
                    && a.source == "agent"
                    && a.decision == "allow")
            );
            let query = json!({"query": "before"});
            client
                .context_tool(agent, ContextTool::Search, query.clone())
                .await
                .unwrap();
            assert!(
                client.snapshot().await.unwrap().approval.audit.iter().any(
                    |a| a.tool == "ctx_search"
                        && a.source == "default"
                        && a.decision == "allow"
                )
            );
            client
                .command(Command::ReplacePermissions {
                    scope: ApprovalScope::Agent(agent),
                    rules: vec![deny("ctx_search")],
                })
                .await
                .unwrap();
            assert!(matches!(
                client.context_tool(agent, ContextTool::Search, query).await,
                Err(Error::PermissionRejected(PermissionDenied {
                    kind: DenialKind::FieldRule,
                    ..
                }))
            ));
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

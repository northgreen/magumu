//! 父 Run 内部子域经受管权限、模型、资源和 Journal 的回归。
#[path = "internal_subagent/http_permissions.rs"]
mod http_permissions;
#[path = "internal_subagent/permissions.rs"]
mod permissions;
use composition_compat::ComponentValue;
use magumu_orchestration::*;
use serde_json::json;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

/// 子域回归只写少量临时文件，使用与该规模相符的文件系统保底。
/// 保留资源账本、配额及准入，避免宿主空闲空间决定权限测试路径。
fn temp_workspace_config() -> AgentSettings {
    let mut config = AgentSettings::demo();
    config.resources.filesystem_floor_bytes =
        std::num::NonZeroU64::new(1 << 20).unwrap();
    config
}

struct Parent(Rc<RefCell<Vec<ModelRequest>>>, serde_json::Value);
impl Model for Parent {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.0.borrow().is_empty();
        let explicit_task = request
            .tools
            .iter()
            .any(|tool| tool.name == "task_complete");
        let arguments = self.1.clone();
        self.0.borrow_mut().push(request);
        Box::pin(async move {
            let event = if first {
                ModelEvent::Call(ToolCall {
                    id: "internal-child".into(),
                    name: "subagent".into(),
                    arguments,
                })
            } else if explicit_task {
                ModelEvent::Call(ToolCall {
                    id: "parent-complete".into(),
                    name: "task_complete".into(),
                    arguments: json!({"summary": "PARENT_COMPLETE"}),
                })
            } else {
                ModelEvent::Text("PARENT_COMPLETE".into())
            };
            events.send(event).await.map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}
struct Child(
    Rc<RefCell<Vec<ModelRequest>>>,
    Option<Rc<tokio::sync::Notify>>,
);
impl Model for Child {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.borrow_mut().push(request);
        let wait = self.1.clone();
        Box::pin(async move {
            events
                .send(ModelEvent::Text("CHILD_RESULT".into()))
                .await
                .map_err(|_| Error::Cancelled)?;
            if let Some(entered) = wait {
                entered.notify_one();
                cancel.cancelled().await;
                return Err(Error::Cancelled);
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}
#[tokio::test]
async fn child_is_private_and_returns_only_after_resource_drain() {
    scenario(false, false).await;
}
#[tokio::test]
async fn trusted_supervisor_has_no_internal_tool_even_with_management_role() {
    scenario(true, false).await;
}
#[tokio::test]
async fn parent_cancel_drains_child_and_closes_all_core_endpoints() {
    scenario(false, true).await;
}
async fn scenario(supervisor: bool, cancel_child: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let parent = Rc::new(RefCell::new(vec![]));
            let child = Rc::new(RefCell::new(vec![]));
            let entered = Rc::new(tokio::sync::Notify::new());
            let config = temp_workspace_config();
            let client = start(
                config,
                BTreeMap::from([
                    (
                        "parent".into(),
                        Rc::new(Parent(
                            parent.clone(),
                            json!({
                                "role": "reviewer", "model": "child", "tools": [],
                                "prompt": "CHILD_PRIVATE_INPUT"
                            }),
                        )) as Rc<dyn Model>,
                    ),
                    (
                        "child".into(),
                        Rc::new(Child(child.clone(), cancel_child.then(|| entered.clone())))
                            as Rc<dyn Model>,
                    ),
                ]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "parent".into(),
                    role: "implementer".into(),
                    model: "parent".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            if supervisor {
                client
                    .command(Command::SetSupervisor {
                        agent,
                        enabled: true,
                    })
                    .await
                    .unwrap();
            }
            let task = client
                .command(Command::SendMessage {
                    agent,
                    text: "PARENT_PRIVATE_INPUT".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            if cancel_child {
                tokio::time::timeout(Duration::from_secs(10), entered.notified())
                    .await
                    .unwrap();
                client
                    .command(Command::CancelCurrent { agent })
                    .await
                    .unwrap();
            }
            let state = tokio::time::timeout(Duration::from_secs(10), async {
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if state.agents[&agent].current.is_none() {
                        break state;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            assert_eq!(
                state.turns[&task].execution.state,
                if cancel_child {
                    TaskState::Cancelled
                } else {
                    TaskState::Completed
                },
                "{:?}",
                state.notices
            );
            assert_eq!(state.agents.len(), 1);
            assert!(state.tasks.is_empty());
            if supervisor {
                assert!(state.subagents.is_empty());
                assert!(
                    !parent.borrow()[0]
                        .tools
                        .iter()
                        .any(|s| s.name == "subagent")
                );
                assert!(child.borrow().is_empty());
                client.shutdown().await.unwrap();
                return;
            }
            assert_eq!(state.subagents.len(), 1);
            let roundtrip = Snapshot::from_value(state.clone().into_value().unwrap()).unwrap();
            assert_eq!(
                serde_json::to_value(&roundtrip).unwrap(),
                serde_json::to_value(&state).unwrap()
            );
            let domain = state.subagents.values().next().unwrap();
            assert!(domain.drained);
            assert!(state.resources[&domain.run].released);
            assert_eq!(child.borrow().len(), 1, "{:?}", state.runs[&domain.run]);
            assert!(child.borrow()[0].tools.is_empty());
            assert!(
                child.borrow()[0]
                    .messages
                    .iter()
                    .all(|m| !m.content.contains("PARENT_PRIVATE_INPUT"))
            );
            if cancel_child {
                assert_eq!(parent.borrow().len(), 1);
                assert_eq!(state.runs[&domain.run].state, RunState::Cancelled);
            } else {
                assert_eq!(parent.borrow().len(), 2);
                assert!(
                    parent.borrow()[1]
                        .messages
                        .iter()
                        .any(|m| m.role == "tool" && m.content.contains("CHILD_RESULT"))
                );
            }
            client
                .command(Command::SetSupervisor {
                    agent,
                    enabled: true,
                })
                .await
                .unwrap();
            let application = client.application();
            client.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn nested_child_limits_and_parent_permissions_are_intersected() {
    for max_depth in [1, 2] {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let parent = Rc::new(RefCell::new(vec![]));
                let middle = Rc::new(RefCell::new(vec![]));
                let leaf = Rc::new(RefCell::new(vec![]));
                let models = BTreeMap::from([
                    (
                        "root".into(),
                        Rc::new(Parent(
                            parent.clone(),
                            json!({
                                "role": "implementer", "model": "middle",
                                "tools": ["subagent"], "prompt": "MIDDLE_ONLY", "max_steps": 4,
                            }),
                        )) as Rc<dyn Model>,
                    ),
                    (
                        "middle".into(),
                        Rc::new(Parent(
                            middle.clone(),
                            json!({
                                "role": "reviewer", "model": "leaf",
                                "tools": [], "prompt": "LEAF_ONLY", "max_steps": 2,
                            }),
                        )) as Rc<dyn Model>,
                    ),
                    (
                        "leaf".into(),
                        Rc::new(Child(leaf.clone(), None)) as Rc<dyn Model>,
                    ),
                ]);
                let mut config = temp_workspace_config();
                config.subagents.max_depth = max_depth;
                for role in &mut config.roles {
                    role.tools.retain(|tool| tool == "subagent");
                }
                let client = start(
                    config,
                    models,
                    Tools::default(),
                    Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap();
                client
                    // 单独准入委派，保持人工审查以隔离子域数量断言。
                    .command(Command::AddApprovalRule {
                        scope: ApprovalScope::Workspace,
                        tool: "subagent".into(),
                        pattern: ".*".into(),
                    })
                    .await
                    .unwrap();
                let agent = client
                    .command(Command::CreateAgent {
                        name: "root".into(),
                        role: "implementer".into(),
                        model: "root".into(),
                        workspace: root.path().into(),
                    })
                    .await
                    .unwrap();
                let task = client
                    .command(Command::CreateTask {
                        title: "ROOT_ONLY".into(),
                        acceptance: "nested".into(),
                        parent: None,
                        dependencies: vec![],
                    })
                    .await
                    .unwrap();
                client
                    .command(Command::Assign {
                        agent,
                        task,
                        revision: 0,
                    })
                    .await
                    .unwrap();
                let state = tokio::time::timeout(Duration::from_secs(10), async {
                    let mut events = client.subscribe();
                    loop {
                        let snapshot = client.snapshot().await.unwrap();
                        assert!(
                            snapshot.interactions.values().all(|interaction| {
                                interaction.expired
                                    || interaction.answer.is_some()
                            }),
                            "显式委派准入仍触发确认：{:?}",
                            snapshot.interactions,
                        );
                        if snapshot.agents[&agent].current.is_none() {
                            break snapshot;
                        }
                        events.recv().await.unwrap();
                    }
                })
                .await
                .unwrap();
                assert_eq!(
                    state.subagents.len(),
                    max_depth,
                    "tool replies: {:?}",
                    parent
                        .borrow()
                        .iter()
                        .flat_map(|request| {
                            request
                                .messages
                                .iter()
                                .filter(|message| message.role == "tool")
                        })
                        .collect::<Vec<_>>(),
                );
                assert_eq!(state.agents.len(), 1);
                assert_eq!(state.tasks.len(), 1);
                assert_eq!(state.tasks[&task].state, TaskState::AwaitingReview);
                assert!(state.tasks[&task].completion.is_some());
                assert!(
                    state
                        .subagents
                        .values()
                        .all(|d| d.drained && state.resources[&d.run].released)
                );
                assert!(
                    middle.borrow()[0]
                        .tools
                        .iter()
                        .all(|s| s.name == "subagent")
                );
                if max_depth == 1 {
                    assert!(leaf.borrow().is_empty());
                    assert!(
                        middle.borrow()[1]
                            .messages
                            .iter()
                            .any(|m| m.role == "tool" && m.content.contains("InvalidTransition"))
                    );
                } else {
                    assert_eq!(leaf.borrow().len(), 1);
                    assert!(
                        leaf.borrow()[0]
                            .messages
                            .iter()
                            .all(|m| !m.content.contains("MIDDLE_ONLY")
                                && !m.content.contains("ROOT_ONLY"))
                    );
                }
                let child_task = state.subagents.values().next().unwrap().task;
                assert!(matches!(
                    client
                        .command(Command::Resume {
                            task: child_task,
                            revision: state.execution(child_task).unwrap().revision,
                        })
                        .await,
                    Err(Error::InvalidTransition(_))
                ));
                let app = client.application();
                client.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            })
            .await;
    }
}

struct Probe(Rc<RefCell<Vec<ModelRequest>>>);
impl Model for Probe {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = !request
            .messages
            .iter()
            .any(|message| message.role == "tool");
        self.0.borrow_mut().push(request);
        Box::pin(async move {
            let event = if first {
                ModelEvent::Call(ToolCall {
                    id: "probe".into(),
                    name: "fixture.probe".into(),
                    arguments: json!({"path": "blocked"}),
                })
            } else {
                ModelEvent::Text("DENIAL_OBSERVED".into())
            };
            events.send(event).await.map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}
struct CountCalls(Rc<std::cell::Cell<usize>>);
impl Tool for CountCalls {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Ok(json!({"executed": true})) })
    }
}
#[tokio::test]
async fn child_cannot_bypass_parent_field_rule_through_own_identity() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let parent = Rc::new(RefCell::new(vec![]));
        let child = Rc::new(RefCell::new(vec![]));
        let count = Rc::new(std::cell::Cell::new(0));
        let tools = Tools::default();
        let _tool = tools.register(ToolSpec {
            name: "fixture.probe".into(), description: "field probe".into(),
            input: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
            output: json!({"type": "object"}), permission: Permission::Read,
            generation: 0, parallel: false, default_policy: None,
        }, CountCalls(count.clone())).unwrap();
        let mut config = temp_workspace_config();
        for role in &mut config.roles { role.tools.push("fixture.probe".into()); }
        let client = start(config, BTreeMap::from([
            ("parent".into(), Rc::new(Parent(parent, json!({
                "role": "reviewer", "model": "child", "tools": ["fixture.probe"],
                "prompt": "try blocked field",
            }))) as Rc<dyn Model>),
            ("child".into(), Rc::new(Probe(child.clone())) as Rc<dyn Model>),
        ]), tools, Journal::memory(), Snapshot::default()).unwrap();
        let agent = client.command(Command::CreateAgent {
            name: "parent".into(), role: "implementer".into(), model: "parent".into(),
            workspace: root.path().into(),
        }).await.unwrap();
        client.command(Command::SetYolo { scope: ApprovalScope::Workspace, enabled: true }).await.unwrap();
        client.command(Command::ReplacePermissions {
            scope: ApprovalScope::Agent(agent),
            rules: vec![serde_json::from_value(json!({
                "id": "parent-only", "tool": "fixture.probe", "effect": "conditional_deny",
                "condition": {"kind": "all", "fields": [{
                    "path": ["arguments", "path"], "test": {
                        "op": "eq", "value": {"type": "string", "value": "blocked"}
                    }
                }]}
            })).unwrap()],
        }).await.unwrap();
        client.command(Command::SendMessage {
            agent,
            text: "spawn isolated probe".into(),
            blocks: vec![],
        }).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut events = client.subscribe();
            while client.snapshot().await.unwrap().agents[&agent].current.is_some() {
                events.recv().await.unwrap();
            }
        }).await.unwrap();
        assert_eq!(count.get(), 0);
        assert_eq!(child.borrow().len(), 2);
        assert!(child.borrow()[1].messages.iter().any(|m| m.role == "tool"
            && m.content.contains("FieldRule")));
        client.shutdown().await.unwrap();
    }).await;
}

struct ParallelParent;
impl Model for ParallelParent {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        Box::pin(async move {
            for id in ["child-one", "child-two"] {
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: id.into(),
                        name: "subagent".into(),
                        arguments: json!({
                            "role": "implementer", "model": "writer",
                            "tools": ["fixture.probe"], "prompt": id,
                        }),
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
struct HoldWrite {
    active: Rc<std::cell::Cell<usize>>,
    maximum: Rc<std::cell::Cell<usize>>,
    calls: Rc<std::cell::Cell<usize>>,
}
impl Tool for HoldWrite {
    fn execute(
        &self,
        context: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let (active, maximum, calls) = (
            self.active.clone(),
            self.maximum.clone(),
            self.calls.clone(),
        );
        Box::pin(async move {
            calls.set(calls.get() + 1);
            active.set(active.get() + 1);
            maximum.set(maximum.get().max(active.get()));
            context.cancel.cancelled().await;
            active.set(active.get() - 1);
            Err(Error::Cancelled)
        })
    }
}
#[tokio::test]
async fn parallel_children_share_write_lock_and_parent_double_stop_drains_waiters()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let requests = Rc::new(RefCell::new(vec![]));
            let active = Rc::new(std::cell::Cell::new(0));
            let maximum = Rc::new(std::cell::Cell::new(0));
            let calls = Rc::new(std::cell::Cell::new(0));
            let tools = Tools::default();
            let _registration = tools
                .register(
                    ToolSpec {
                        name: "fixture.probe".into(),
                        description: "write lock probe".into(),
                        input: json!({"type": "object"}),
                        output: json!({"type": "object"}),
                        permission: Permission::Write,
                        generation: 0,
                        parallel: false,
                        default_policy: None,
                    },
                    HoldWrite {
                        active: active.clone(),
                        maximum: maximum.clone(),
                        calls: calls.clone(),
                    },
                )
                .unwrap();
            let mut config = temp_workspace_config();
            config.roles[0].tools.push("fixture.probe".into());
            let client = start(
                config,
                BTreeMap::from([
                    ("root".into(), Rc::new(ParallelParent) as Rc<dyn Model>),
                    (
                        "writer".into(),
                        Rc::new(Probe(requests.clone())) as Rc<dyn Model>,
                    ),
                ]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "root".into(),
                    role: "implementer".into(),
                    model: "root".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let task = client
                .command(Command::SendMessage {
                    agent,
                    text: "parallel child writes".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if requests.borrow().len() == 2 && active.get() == 1 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(client.snapshot().await.unwrap().subagents.len(), 2);
            client
                .command(Command::StopCurrent {
                    agent,
                    force: false,
                })
                .await
                .unwrap();
            assert_eq!(active.get(), 1);
            assert_eq!(calls.get(), 1);
            client
                .command(Command::StopCurrent { agent, force: true })
                .await
                .unwrap();
            let state = tokio::time::timeout(Duration::from_secs(10), async {
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if state.agents[&agent].current.is_none() {
                        break state;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            assert_eq!(maximum.get(), 1);
            assert_eq!(active.get(), 0);
            assert_eq!(calls.get(), 1);
            assert!(state.subagents.values().all(|domain| domain.drained
                && state.resources[&domain.run].released));
            assert_eq!(
                state.turns[&task].execution.state,
                TaskState::Cancelled
            );
            assert!(state.tasks.is_empty());
            let app = client.application();
            client.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

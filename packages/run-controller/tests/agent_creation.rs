use futures_util::FutureExt;
use magumu_run_controller::agent_creation::{CreateAgentRequest, RoleChoice};
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    cell::RefCell, collections::BTreeMap, panic::AssertUnwindSafe, path::Path,
    rc::Rc, time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct LocalModel {
    calls: Vec<ToolCall>,
    requests: RefCell<Vec<ModelRequest>>,
    stop: CancellationToken,
}

impl Model for LocalModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let index = self.requests.borrow().len();
        self.requests.borrow_mut().push(request);
        let response = if index.is_multiple_of(2) {
            self.calls.get(index / 2).cloned().map(ModelEvent::Call)
        } else {
            None
        }
        .unwrap_or_else(|| ModelEvent::Text("local model complete".into()));
        let stop = self.stop.clone();
        Box::pin(async move {
            for event in [response, ModelEvent::Finished] {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err(Error::Cancelled),
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    sent = events.send(event) => {
                        sent.map_err(|_| Error::Cancelled)?;
                    }
                }
            }
            Ok(())
        })
    }
}

#[derive(Debug)]
struct Closed {
    client: std::result::Result<(), String>,
    application: std::result::Result<(), String>,
    endpoints: usize,
}

#[derive(Default)]
struct Host {
    application: Option<Application>,
    client: Option<Client>,
    registrations: Vec<Registration>,
}

impl Host {
    async fn start(
        &mut self,
        root: &Path,
        config: AgentSettings,
        models: &[Rc<LocalModel>; 2],
        journal: Journal,
        snapshot: Snapshot,
    ) -> Result<Client> {
        let app = Application::new();
        self.application = Some(app.clone());
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let tools = Tools::in_application(app.clone());
        self.registrations = tools.builtins_with_attachments(
            AttachmentStore::new(root.join("attachments")),
        )?;
        let models = BTreeMap::from([
            ("parent".into(), models[0].clone() as Rc<dyn Model>),
            ("child".into(), models[1].clone() as Rc<dyn Model>),
        ]);
        let client = start_in_application(
            app, config, models, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn close(&mut self) -> Closed {
        let client = match self.client.take() {
            Some(client) => {
                tokio::time::timeout(Duration::from_secs(2), client.shutdown())
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| {
                        result.map_err(|error| format!("{error:?}"))
                    })
            }
            None => Ok(()),
        };
        self.registrations.clear();
        let (application, endpoints) = match self.application.take() {
            Some(app) => {
                let result = match tokio::time::timeout(
                    Duration::from_secs(2),
                    app.shutdown(),
                )
                .await
                {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(error) => {
                        app.cancellation().cancel();
                        Err(error.to_string())
                    }
                };
                (result, app.executor().live_endpoints())
            }
            None => (Ok(()), 0),
        };
        Closed {
            client,
            application,
            endpoints,
        }
    }
}

fn check_closed(closed: &Closed) {
    assert!(closed.client.is_ok(), "{closed:?}");
    assert!(closed.application.is_ok(), "{closed:?}");
    assert_eq!(closed.endpoints, 0, "{closed:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn dedicated_role_creation_revocation_and_recovery(prefix in "[a-z]{8,20}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(scenario(prefix)));
    }
}

async fn scenario(prefix: String) {
    let root = tempfile::tempdir().unwrap();
    let stop = CancellationToken::new();
    let models = [
        Rc::new(LocalModel {
            calls: creation_calls(root.path(), &prefix),
            requests: RefCell::new(Vec::new()),
            stop: stop.clone(),
        }),
        Rc::new(LocalModel {
            calls: Vec::new(),
            requests: RefCell::new(Vec::new()),
            stop: stop.clone(),
        }),
    ];
    let mut host = Host::default();
    // 工作十五秒，最后两级关闭各两秒；失败与panic也先回收。
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(15),
        exercise(&mut host, root.path(), &models, &prefix),
    ))
    .catch_unwind()
    .await;
    stop.cancel();
    let closed = host.close().await;
    check_closed(&closed);
    match outcome {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => panic!("agent creation failed: {error:?}"),
        Ok(Err(error)) => panic!("agent creation timed out: {error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
    let (journal, final_snapshot) =
        Journal::open(&root.path().join("creation.jsonl"))
            .expect("shutdown releases the real journal lock");
    check_recovered(&final_snapshot, &prefix);
    check_disk(root.path(), &prefix);
    drop(journal);
}

fn creation_calls(root: &Path, prefix: &str) -> Vec<ToolCall> {
    [
        ("created", vec!["tools.list"], true),
        ("excess", vec!["tools.list"], true),
        ("confirmation", vec![], false),
    ]
    .into_iter()
    .map(|(phase, tools, confirm_write)| ToolCall {
        id: format!("{prefix}-{phase}-call"),
        name: "agent.create".into(),
        arguments: json!({
            "name": format!("{prefix}-{phase}-agent"),
            "role": {"kind": "Dedicated", "value": {
                "name": format!("{prefix}-{phase}-role"),
                "system_prompt": format!("{prefix} dedicated instructions"),
                "tools": tools, "capabilities": [],
                "write": false, "execute": false, "manage": false,
                "confirm_write": confirm_write
            }},
            "model": "child", "workspace": root.to_str().unwrap()
        }),
    })
    .collect()
}

async fn send(client: &Client, agent: Id, text: String) -> Result<Snapshot> {
    client
        .command(Command::SendMessage {
            agent,
            text,
            blocks: vec![],
        })
        .await?;
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await?;
        if snapshot
            .agents
            .values()
            .all(|agent| agent.current.is_none() && agent.queue.is_empty())
        {
            return Ok(snapshot);
        }
        match events.recv().await {
            Ok(_)
            | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(error) => return Err(Error::Protocol(error.to_string())),
        }
    }
}

fn child_id(snapshot: &Snapshot, prefix: &str) -> Id {
    snapshot
        .agents
        .values()
        .find(|agent| agent.name == format!("{prefix}-created-agent"))
        .unwrap_or_else(|| {
            panic!(
                "model agent.create publishes its child; tools={:?}; runs={:?}",
                snapshot.tools, snapshot.runs,
            )
        })
        .id
}

async fn exercise(
    host: &mut Host,
    root: &Path,
    models: &[Rc<LocalModel>; 2],
    prefix: &str,
) -> Result<()> {
    let path = root.join("creation.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let mut initial_config = AgentSettings::demo();
    initial_config.context_limit = 1_000_000;
    let client = host
        .start(root, initial_config.clone(), models, journal, snapshot)
        .await?;
    let parent = client
        .command(Command::CreateAgent {
            name: format!("{prefix}-parent"),
            role: "implementer".into(),
            model: "parent".into(),
            workspace: root.into(),
        })
        .await?;
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Agent(parent),
            enabled: true,
        })
        .await?;
    let before = client.snapshot().await?;
    let created = send(&client, parent, format!("{prefix}-create")).await?;
    let child = child_id(&created, prefix);
    check_created(&before, &created, models, parent, child, prefix);
    check_disk(root, prefix);

    let first = send(&client, child, format!("{prefix}-child-first")).await?;
    check_child_request(&models[1].requests.borrow(), 0, prefix, true);
    assert_eq!(first.agents[&child].session, created.agents[&child].session);
    let mut revoked = first.roles["implementer"].clone();
    revoked.tools.retain(|tool| tool != "tools.list");
    client.command(Command::UpdateRole(revoked.clone())).await?;
    let second =
        send(&client, child, format!("{prefix}-child-revoked")).await?;
    check_child_request(&models[1].requests.borrow(), 1, prefix, false);
    assert_eq!(second.roles["implementer"], revoked);
    assert_eq!(
        second.agents[&child].session,
        created.agents[&child].session
    );
    assert!(second.agents[&child].current.is_none());
    assert!(
        second
            .runs
            .values()
            .filter(|run| run.agent == child)
            .all(|run| run.state == RunState::Completed && run.error.is_none())
    );

    let trusted = client
        .command(Command::CreateIndependentAgent(CreateAgentRequest {
            name: format!("{prefix}-trusted"),
            role: RoleChoice::Existing {
                name: format!("{prefix}-created-role"),
            },
            model: "child".into(),
            workspace: root.to_path_buf().into(),
        }))
        .await?;
    let reused = client.snapshot().await?;
    assert!(reused.agents.contains_key(&trusted));
    assert!(!reused.created_agents.contains_key(&trusted));
    assert_eq!(reused.agents[&trusted].role, reused.agents[&child].role);
    assert_ne!(
        reused.agents[&trusted].session,
        reused.agents[&child].session
    );
    assert!(
        reused.sessions[&reused.agents[&trusted].session]
            .messages
            .is_empty()
    );
    assert_eq!(reused.dedicated_roles.len(), 1);
    assert_eq!(reused.roles, second.roles);
    for phase in ["excess", "confirmation"] {
        let before = client.snapshot().await?;
        let failed = send(&client, parent, format!("{prefix}-{phase}")).await?;
        check_denied(&before, &failed, prefix, phase);
    }
    assert_eq!(models[0].requests.borrow().len(), 6);
    assert_eq!(models[1].requests.borrow().len(), 2);
    let settled = client.snapshot().await?;
    check_closed(&host.close().await);
    let (journal, reopened) = Journal::open(&path)?;
    check_recovered(&reopened, prefix);
    assert_eq!(
        reopened.agents[&child].session,
        settled.agents[&child].session
    );
    // 恢复使用最初配置；运行时父角色改动由配置重新提供。
    let client = host
        .start(root, initial_config, models, journal, reopened)
        .await?;
    let counts = request_counts(models);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let restored = client.snapshot().await?;
    check_recovered(&restored, prefix);
    assert_eq!(request_counts(models), counts);
    assert_eq!(
        restored.agents[&child].session,
        settled.agents[&child].session
    );
    assert_eq!(restored.roles["implementer"], before.roles["implementer"]);
    assert_eq!(restored.agents[&trusted].role, restored.agents[&child].role);
    assert!(!restored.created_agents.contains_key(&trusted));
    Ok(())
}

fn request_counts(models: &[Rc<LocalModel>; 2]) -> [usize; 2] {
    models.each_ref().map(|model| model.requests.borrow().len())
}

fn check_created(
    before: &Snapshot,
    created: &Snapshot,
    models: &[Rc<LocalModel>; 2],
    parent: Id,
    child: Id,
    prefix: &str,
) {
    assert_eq!(created.agents.len(), before.agents.len() + 1);
    assert_eq!(created.roles.len(), before.roles.len() + 1);
    for (name, role) in &before.roles {
        assert_eq!(&created.roles[name], role);
    }
    let agent = &created.agents[&child];
    assert_eq!(agent.role, format!("{prefix}-created-role"));
    assert_eq!(agent.model, "child");
    assert_eq!(agent.workspace, before.agents[&parent].workspace);
    assert!(agent.enabled && agent.current.is_none() && agent.queue.is_empty());
    assert_ne!(agent.session, created.agents[&parent].session);
    assert!(created.sessions[&agent.session].messages.is_empty());
    assert_eq!(created.sessions.len(), before.sessions.len() + 1);
    assert!(created.runs.values().all(|run| run.agent != child));
    assert!(models[1].requests.borrow().is_empty());
    let grant = &created.created_agents[&child];
    assert_eq!(grant.creator, parent);
    let call = created
        .tools
        .iter()
        .find(|tool| tool.id == format!("{prefix}-created-call"))
        .unwrap();
    assert_eq!(call.agent, parent);
    assert_eq!(call.name, "agent.create");
    assert_eq!(call.error, None);
    assert_eq!(call.output, Some(json!({"agent": child})));
    assert!(matches!(call.approval, Some(ApprovalSource::Yolo {
        scope: ApprovalScope::Agent(id)
    }) if id == parent));
    let run = &created.runs[&call.run];
    assert_eq!(run.state, RunState::Completed);
    assert_eq!(run.error, None);
    assert_eq!(grant.source_execution, run.task);
    assert_eq!(created.execution(run.task).unwrap().assigned, Some(parent));
    let requests = models[0].requests.borrow();
    assert_eq!(requests.len(), 2);
    let ceiling_tools = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect::<Vec<_>>();
    assert_eq!(grant.ceiling.tools, ceiling_tools);
    assert!(grant.ceiling.capabilities.is_empty());
    let mut expected_ceiling = before.roles["implementer"].clone();
    expected_ceiling.tools = ceiling_tools;
    expected_ceiling.capabilities.clear();
    assert_eq!(grant.ceiling, expected_ceiling);
    let reply = requests[1]
        .messages
        .iter()
        .find(|message| {
            message.role == "tool"
                && message.call_id.as_deref() == Some(&call.id)
        })
        .expect("the real tool reply reaches the parent's next generation");
    let content = reply
        .content
        .split_once('\n')
        .filter(|(header, _)| header.starts_with("[source session="))
        .map_or(reply.content.as_str(), |(_, body)| body);
    let output: Value = serde_json::from_str(content).unwrap();
    assert_eq!(output, json!({"ok": true, "result": {"agent": child}}));
}

fn check_child_request(
    requests: &[ModelRequest],
    index: usize,
    prefix: &str,
    allowed: bool,
) {
    assert_eq!(requests.len(), index + 1);
    let request = &requests[index];
    assert!(request.messages.iter().any(|message| {
        message.role == "system"
            && message
                .content
                .contains(&format!("{prefix} dedicated instructions"))
    }));
    let names = request
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>();
    let expected = if allowed { vec!["tools.list"] } else { vec![] };
    assert_eq!(names, expected);
    assert!(request.messages.iter().all(|message| {
        let body = message
            .content
            .split_once('\n')
            .filter(|(header, _)| header.starts_with("[source session="))
            .map_or(message.content.as_str(), |(_, body)| body);
        body != format!("{prefix}-create")
    }));
}

fn check_denied(
    before: &Snapshot,
    after: &Snapshot,
    prefix: &str,
    phase: &str,
) {
    assert_eq!(
        after.agents.keys().collect::<Vec<_>>(),
        before.agents.keys().collect::<Vec<_>>()
    );
    assert_eq!(after.roles, before.roles);
    assert_eq!(after.sessions.len(), before.sessions.len());
    assert_eq!(
        serde_json::to_value(&after.dedicated_roles).unwrap(),
        serde_json::to_value(&before.dedicated_roles).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&after.created_agents).unwrap(),
        serde_json::to_value(&before.created_agents).unwrap()
    );
    let call = after
        .tools
        .iter()
        .find(|tool| tool.id == format!("{prefix}-{phase}-call"))
        .expect("failed creation has an explicit tool result");
    let reason = if phase == "excess" {
        "tool exceeds parent selection: tools.list"
    } else {
        "parent.confirm_write required"
    };
    assert!(
        matches!(&call.error, Some(Error::PermissionDenied(message))
        if message == &format!("agent.create: {reason}")),
        "{call:?}"
    );
    assert!(call.output.is_none());
}

fn check_recovered(snapshot: &Snapshot, prefix: &str) {
    check_creation(snapshot, prefix);
    let child = child_id(snapshot, prefix);
    let grant = &snapshot.created_agents[&child];
    assert!(snapshot.runs.values().any(|run| {
        run.task == grant.source_execution
            && run.agent == grant.creator
            && run.state == RunState::Completed
    }));
    assert!(
        snapshot
            .agents
            .values()
            .all(|agent| { agent.current.is_none() && agent.queue.is_empty() })
    );
}

fn check_creation(snapshot: &Snapshot, prefix: &str) {
    let child = child_id(snapshot, prefix);
    let role_name = format!("{prefix}-created-role");
    assert_eq!(snapshot.dedicated_roles.len(), 1);
    let role = &snapshot.dedicated_roles[0].role;
    assert_eq!(role.name, role_name);
    assert_eq!(&snapshot.roles[&role_name], role);
    assert_eq!(
        role.system_prompt,
        format!("{prefix} dedicated instructions")
    );
    assert_eq!(role.tools, vec!["tools.list"]);
    assert!(role.capabilities.is_empty());
    assert!(!role.write && !role.execute && !role.manage);
    assert!(role.confirm_write);
    assert_eq!(snapshot.agents[&child].role, role_name);
    assert_eq!(snapshot.created_agents.len(), 1);
    let grant = &snapshot.created_agents[&child];
    assert!(snapshot.agents.contains_key(&grant.creator));
    assert_eq!(
        snapshot.execution(grant.source_execution).unwrap().assigned,
        Some(grant.creator)
    );
}

fn check_disk(root: &Path, prefix: &str) {
    let bytes = std::fs::read(root.join("creation.jsonl")).unwrap();
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .expect("creation checkpoint is a complete journal record");
    let records = bytes[..=end]
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice::<Snapshot>(line).unwrap())
        .collect::<Vec<_>>();
    let index = records
        .iter()
        .position(|snapshot| {
            snapshot
                .agents
                .values()
                .any(|agent| agent.name == format!("{prefix}-created-agent"))
        })
        .expect("the journal contains the child creation checkpoint");
    let first = &records[index];
    check_creation(first, prefix);
    let child = child_id(first, prefix);
    assert!(
        first.sessions[&first.agents[&child].session]
            .messages
            .is_empty()
    );
    for snapshot in &records[..index] {
        assert!(
            !snapshot
                .roles
                .contains_key(&format!("{prefix}-created-role"))
        );
        assert!(snapshot.dedicated_roles.is_empty());
        assert!(!snapshot.created_agents.contains_key(&child));
    }
    for snapshot in &records {
        for phase in ["excess", "confirmation"] {
            assert!(
                !snapshot
                    .roles
                    .contains_key(&format!("{prefix}-{phase}-role"))
            );
            assert!(snapshot.agents.values().all(|agent| {
                agent.name != format!("{prefix}-{phase}-agent")
            }));
        }
    }
}

#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use magumu_run_controller::*;
use magumu_tools_provider::FileFailure;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};

fn patch(path: &str) -> ToolCall {
    ToolCall {
        id: "patch".into(),
        name: "fs.patch".into(),
        arguments: json!({"path":path,"expected":"before","replacement":"after"}),
    }
}
fn model(call: ToolCall) -> Rc<dyn Model> {
    Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
        Ok(vec![ModelEvent::Call(call), ModelEvent::Finished]),
        Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
    ]))))
}
async fn agent(client: &Client, dir: &std::path::Path, role: &str) -> Id {
    client
        .command(Command::CreateAgent {
            name: role.into(),
            role: role.into(),
            model: "test".into(),
            workspace: dir.into(),
        })
        .await
        .unwrap()
}
async fn message(client: &Client, agent: Id) -> Id {
    client
        .command(Command::SendMessage {
            agent,
            text: "verify auto approval".into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}
async fn wait(client: &Client, check: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = client.snapshot().await.unwrap();
            if check(&s) {
                return s;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    match result {
        Ok(s) => s,
        Err(_) => {
            let s = client.snapshot().await.unwrap();
            panic!(
                "timeout: turns={:?}, runs={:?}, pending={:?}",
                s.turns
                    .values()
                    .map(|t| (&t.execution.state, &t.execution.error))
                    .collect::<Vec<_>>(),
                s.runs
                    .values()
                    .map(|r| (&r.state, &r.error))
                    .collect::<Vec<_>>(),
                s.interactions
                    .values()
                    .map(|i| (i.id, &i.answer, i.expired))
                    .collect::<Vec<_>>()
            )
        }
    }
}
fn waiting(s: &Snapshot) -> bool {
    s.interactions
        .values()
        .any(|i| !i.expired && i.answer.is_none())
}

#[tokio::test]
async fn yolo_approves_managed_agent_creation_with_a_permitted_child_role() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let dir = tempfile::tempdir().unwrap();
        let call = ToolCall {
            id: "create".into(),
            name: "agent.create".into(),
            arguments: json!({"name":"child","role":"reviewer","model":"test","workspace":dir.path()}),
        };
        let client = start(
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), model(call))]),
            Tools::default(),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let agent = agent(&client, dir.path(), "implementer").await;
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(agent),
                enabled: true,
            })
            .await
            .unwrap();
        let task = message(&client, agent).await;
        let state = wait(&client, |s| {
            s.turns[&task].execution.state == TaskState::Completed
        })
        .await;
        assert_eq!(state.agents.len(), 2);
        assert!(state.interactions.is_empty());
        assert!(state.tools.iter().any(|t| t.name == "agent.create"
            && t.error.is_none()
            && t.approval.is_some()));
        client.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn yolo_wakes_pending_approval_and_off_restores_confirmation_with_durable_audit()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "before").unwrap();
        let app = Application::new();
        // 先创建应用根作用域，再安装工具提供者。
        app.start().await.unwrap();
        let attachments = tool_provider::install(&app, dir.path()).await;
        let tools = Tools::in_application(app.clone());
        let _registrations =
            tools.builtins_with_attachments(attachments).unwrap();
        let scripted = Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
            Ok(vec![ModelEvent::Call(patch("a")), ModelEvent::Finished]),
            Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
            Ok(vec![ModelEvent::Call(patch("a")), ModelEvent::Finished]),
            Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
        ]))));
        let journal = dir.path().join("journal.jsonl");
        let (journal_file, snapshot) = Journal::open(&journal).unwrap();
        let client = start_in_application(
            app.clone(),
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), scripted as Rc<dyn Model>)]),
            tools,
            journal_file,
            snapshot,
        )
        .unwrap()
        .client;
        let agent = agent(&client, dir.path(), "implementer").await;
        let first = message(&client, agent).await;
        wait(&client, waiting).await;
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(agent),
                enabled: true,
            })
            .await
            .unwrap();
        let state = wait(&client, |s| {
            s.turns[&first].execution.state == TaskState::Completed
        })
        .await;
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a")).unwrap(),
            "after"
        );
        assert!(matches!(
            state.tools[0].approval,
            Some(ApprovalSource::Yolo { .. })
        ));
        assert!(
            state
                .interactions
                .values()
                .all(|i| i.answer.as_deref() == Some("allow"))
        );
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(agent),
                enabled: false,
            })
            .await
            .unwrap();
        std::fs::write(dir.path().join("a"), "before").unwrap();
        let second = message(&client, agent).await;
        let state = wait(&client, waiting).await;
        assert!(!state.approval.yolo(agent));
        let question = state
            .interactions
            .values()
            .find(|i| i.answer.is_none() && !i.expired)
            .unwrap()
            .id;
        let invalid = client
            .command(Command::Answer {
                interaction: question,
                answer: "allow_once".into(),
            })
            .await;
        assert!(matches!(invalid, Err(Error::InvalidArguments(_))));
        let pending = client.snapshot().await.unwrap();
        assert!(pending.interactions[&question].answer.is_none());
        assert!(!pending.interactions[&question].expired);
        client
            .command(Command::Answer {
                interaction: question,
                answer: "no".into(),
            })
            .await
            .unwrap();
        wait(&client, |s| {
            s.turns[&second].execution.state == TaskState::Completed
        })
        .await;
        assert_eq!(
            client.snapshot().await.unwrap().interactions[&question]
                .answer
                .as_deref(),
            Some("deny")
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a")).unwrap(),
            "before"
        );
        client
            .command(Command::AddApprovalRule {
                scope: ApprovalScope::Agent(agent),
                tool: "process.exec".into(),
                pattern: r#"^\{"args":\["--version"\],"program":"cargo"\}$"#
                    .into(),
            })
            .await
            .unwrap();
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
        let (_, state) = Journal::open(&journal).unwrap();
        assert!(!state.approval.yolo(agent));
        assert_eq!(state.approval.rule_count(agent), 1);
        assert!(
            state.tools.iter().any(|t| matches!(
                t.approval,
                Some(ApprovalSource::Yolo { .. })
            ))
        );
    }
}

#[tokio::test]
async fn regex_matches_only_exact_tool_and_json_parameters_and_removal_reinstates_prompt()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "before").unwrap();
        let app = Application::new();
        // 先创建应用根作用域，再安装工具提供者。
        app.start().await.unwrap();
        let attachments = tool_provider::install(&app, dir.path()).await;
        let tools = Tools::in_application(app.clone());
        let _registrations =
            tools.builtins_with_attachments(attachments).unwrap();
        let client = start_in_application(
            app.clone(),
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), model(patch("a")))]),
            tools,
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let agent = agent(&client, dir.path(), "implementer").await;
        let bad = client
            .command(Command::AddApprovalRule {
                scope: ApprovalScope::Agent(agent),
                tool: "fs.patch".into(),
                pattern: "[".into(),
            })
            .await;
        assert!(matches!(bad, Err(Error::InvalidArguments(_))));
        assert!(client.snapshot().await.unwrap().approval.agents.is_empty());
        let wrong = client
            .command(Command::AddApprovalRule {
                scope: ApprovalScope::Workspace,
                tool: "process.exec".into(),
                pattern: ".*".into(),
            })
            .await
            .unwrap();
        let first = message(&client, agent).await;
        wait(&client, waiting).await;
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a")).unwrap(),
            "before"
        );
        let rule = client
            .command(Command::AddApprovalRule {
                scope: ApprovalScope::Agent(agent),
                tool: "fs.patch".into(),
                pattern: r#""path":"a""#.into(),
            })
            .await
            .unwrap();
        let state = wait(&client, |s| {
            s.turns[&first].execution.state == TaskState::Completed
        })
        .await;
        assert!(
            matches!(state.tools[0].approval,Some(ApprovalSource::Rule{id,..})if id==rule)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a")).unwrap(),
            "after"
        );
        assert!(
            client
                .command(Command::RemoveApprovalRule {
                    scope: ApprovalScope::Workspace,
                    id: rule
                })
                .await
                .is_err()
        );
        client
            .command(Command::RemoveApprovalRule {
                scope: ApprovalScope::Agent(agent),
                id: rule,
            })
            .await
            .unwrap();
        client
            .command(Command::RemoveApprovalRule {
                scope: ApprovalScope::Workspace,
                id: wrong,
            })
            .await
            .unwrap();
        assert_eq!(
            client.snapshot().await.unwrap().approval.rule_count(agent),
            0
        );
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn workspace_inheritance_agent_override_and_yolo_never_grants_role_or_path_authority()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let dir = tempfile::tempdir().unwrap();
        let app = Application::new();
        // 先创建应用根作用域，再安装工具提供者。
        app.start().await.unwrap();
        let attachments = tool_provider::install(&app, dir.path()).await;
        let tools = Tools::in_application(app.clone());
        let _registrations =
            tools.builtins_with_attachments(attachments).unwrap();
        let client = start_in_application(
            app.clone(),
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), model(patch("../escape")))]),
            tools,
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let implementer = agent(&client, dir.path(), "implementer").await;
        let reviewer = agent(&client, dir.path(), "reviewer").await;
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Workspace,
                enabled: true,
            })
            .await
            .unwrap();
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(reviewer),
                enabled: false,
            })
            .await
            .unwrap();
        let state = client.snapshot().await.unwrap();
        assert!(state.approval.yolo(implementer));
        assert!(!state.approval.yolo(reviewer));
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Workspace,
                enabled: false,
            })
            .await
            .unwrap();
        let reset = client.snapshot().await.unwrap();
        assert!(
            !reset.approval.yolo(implementer) && !reset.approval.yolo(reviewer)
        );
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(reviewer),
                enabled: true,
            })
            .await
            .unwrap();
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Workspace,
                enabled: true,
            })
            .await
            .unwrap();
        let reset = client.snapshot().await.unwrap();
        assert!(
            reset.approval.yolo(implementer) && reset.approval.yolo(reviewer)
        );
        assert!(reset.approval.agents.values().all(|s| s.yolo.is_none()));
        let first = message(&client, implementer).await;
        let state = wait(&client, |s| {
            s.turns[&first].execution.state == TaskState::Completed
        })
        .await;
        assert!(state.tools.iter().any(|t| matches!(
            &t.error,
            Some(Error::FileAccess {
                reason: FileFailure::OutsideWorkspace,
                ..
            })
        )));
        assert!(!waiting(&state));
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
        let tools = Tools::default();
        let _registrations = tools.builtins().unwrap();
        let client = start(
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), model(patch("a")))]),
            tools,
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let reviewer = agent(&client, dir.path(), "reviewer").await;
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(reviewer),
                enabled: true,
            })
            .await
            .unwrap();
        let first = message(&client, reviewer).await;
        let state = wait(&client, |s| {
            s.turns[&first].execution.state == TaskState::Completed
        })
        .await;
        assert!(state.tools.iter().any(|t| matches!(
            &t.error,
            Some(Error::PermissionRejected(permission::PermissionDenied {
                kind: permission::DenialKind::HardBoundary,
                ..
            }))
        )));
        assert!(!dir.path().join("a").exists());
        client.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn automatic_approval_does_not_answer_questions() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let dir = tempfile::tempdir().unwrap();
        let call = ToolCall {
            id: "question".into(),
            name: "send".into(),
            arguments: json!({
                "target": {"kind": "User"},
                "text": "choose explicitly"
            }),
        };
        let client = start(
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), model(call))]),
            Tools::default(),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let agent = agent(&client, dir.path(), "implementer").await;
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Workspace,
                enabled: true,
            })
            .await
            .unwrap();
        let id = message(&client, agent).await;
        let state = wait(&client, waiting).await;
        assert!(
            state
                .interactions
                .values()
                .any(|i| matches!(i.kind, InteractionKind::Question { .. })
                    && i.answer.is_none())
        );
        let cancelled = client
            .command(Command::CancelCurrent { agent })
            .await
            .unwrap();
        assert_eq!(cancelled, id);
        client.shutdown().await.unwrap();
    }
}

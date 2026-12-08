//! 通过受管检视接口验证只读语义，不调用外部模型。
use magumu_context::RecoveryStateExt;
use magumu_run_controller::*;
use serde_json::json;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct CountedModel {
    calls: Rc<Cell<usize>>,
    hold: bool,
}
impl Model for CountedModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let calls = self.calls.clone();
        let hold = self.hold;
        Box::pin(async move {
            calls.set(calls.get() + 1);
            if hold {
                let _events = events;
                cancel.cancelled().await;
                return Err(Error::Cancelled);
            }
            events
                .send(ModelEvent::Text("done".into()))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)?;
            Ok(())
        })
    }
}
struct NeverTool(Rc<Cell<usize>>);
impl Tool for NeverTool {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Ok(json!({})) })
    }
}
fn models(calls: Rc<Cell<usize>>, hold: bool) -> Models {
    BTreeMap::from([(
        "test".into(),
        Rc::new(CountedModel { calls, hold }) as Rc<dyn Model>,
    )])
}
async fn create_agent(client: &Client, root: &std::path::Path) -> Id {
    client
        .command(Command::CreateAgent {
            name: "inspect".into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}
async fn assign(client: &Client, agent: Id) -> Id {
    let task = client
        .command(Command::CreateTask {
            title: "inspect task".into(),
            acceptance: "no replay".into(),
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
    task
}
async fn completed(client: &Client, turn: Id) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = client.snapshot().await.unwrap();
            assert_ne!(
                state.turns[&turn].execution.state,
                TaskState::Failed,
                "{:?}",
                state.turns[&turn].execution.error
            );
            if state.turns[&turn].execution.state == TaskState::Completed {
                return state;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn idle_inspection_and_draft_do_not_change_state_journal_or_execute_anything()
 {
    tokio::task::LocalSet::new()
        .run_until(idle_scenario())
        .await;
}
async fn idle_scenario() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("journal.jsonl");
    let (journal, snapshot) = Journal::open(&path).unwrap();
    let calls = Rc::new(Cell::new(0));
    let executed = Rc::new(Cell::new(0));
    let tools = Tools::default();
    let mut registrations = Vec::new();
    for (name, permission) in [
        ("preview.read", Permission::Read),
        ("preview.write", Permission::Write),
    ] {
        registrations.push(
            tools
                .register(
                    ToolSpec {
                        default_policy: None,
                        name: name.into(),
                        description: name.into(),
                        input: json!({"type":"object"}),
                        output: json!({"type":"object"}),
                        generation: 0,
                        permission,
                        parallel: true,
                    },
                    NeverTool(executed.clone()),
                )
                .unwrap(),
        );
    }
    let mut config = AgentSettings::demo();
    let role = config
        .roles
        .iter_mut()
        .find(|role| role.name == "reviewer")
        .unwrap();
    role.tools = vec!["preview.read".into(), "preview.write".into()];
    let client = start(
        config,
        models(calls.clone(), false),
        tools,
        journal,
        snapshot,
    )
    .unwrap()
    .client;
    let agent = create_agent(&client, root.path()).await;
    client.durable_snapshot().await.unwrap();
    let before = client.snapshot().await.unwrap();
    let bytes = std::fs::read(&path).unwrap();

    for draft in [None, Some("INSPECTION_DRAFT_SENTINEL".into())] {
        let report = client
            .inspect_context(ContextInspectionRequest {
                agent,
                draft: draft.clone(),
            })
            .await
            .unwrap();
        assert_eq!(report.task, None);
        assert_eq!(report.run, None);
        assert!(report.problem.is_none());
        assert!(report.tokens.unwrap() <= report.input_budget);
        let usage = report.context_usage.as_ref().unwrap();
        assert_eq!(Some(usage.input), report.tokens);
        assert_eq!(usage.input_budget, report.input_budget);
        assert_eq!(
            usage.input,
            usage.segments.iter().map(|part| part.tokens).sum::<usize>()
        );
        let current = usage
            .segments
            .iter()
            .find(|segment| segment.part == ContextUsagePart::Current)
            .unwrap()
            .tokens;
        assert_eq!(current > 0, draft.is_some());
        let request = report.request.unwrap();
        assert_eq!(
            request.cache_key,
            prompt_cache_scope(
                &before.sessions[&report.session].recovery.project.id,
                report.session,
                "conversation",
            )
        );
        assert_eq!(request.messages[0].role, "system");
        assert!(
            request
                .messages
                .last()
                .unwrap()
                .content
                .contains("尚未创建")
        );
        assert_eq!(
            request
                .tools
                .iter()
                .map(|spec| spec.name.as_str())
                .collect::<Vec<_>>(),
            ["preview.read"]
        );
        assert_eq!(
            request.messages.iter().any(|message| message
                .content
                .contains("INSPECTION_DRAFT_SENTINEL")),
            draft.is_some()
        );
    }
    let blocked = client
        .inspect_context(ContextInspectionRequest {
            agent,
            draft: Some("oversized for model ".repeat(10_000)),
        })
        .await
        .unwrap();
    assert_eq!(blocked.problem, Some(Error::ContextBudgetExceeded));
    assert!(
        blocked.request.is_none(),
        "不能用上一次请求或空消息冒充新投影"
    );
    assert!(blocked.would_compress);
    assert!(blocked.context_usage.is_none());
    assert!(matches!(
        client
            .inspect_context(ContextInspectionRequest {
                agent: u64::MAX,
                draft: None,
            })
            .await,
        Err(Error::Unknown(_))
    ));
    let after = client.snapshot().await.unwrap();
    assert_eq!(calls.get(), 0);
    assert_eq!(executed.get(), 0);
    assert_eq!(after.sequence, before.sequence);
    assert_eq!(after.next_id, before.next_id);
    assert!(
        after.tasks.is_empty()
            && after.runs.is_empty()
            && after.tools.is_empty()
    );
    assert_eq!(
        serde_json::to_value(&after.sessions).unwrap(),
        serde_json::to_value(&before.sessions).unwrap()
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    client.shutdown().await.unwrap();
    assert_eq!(client.application().executor().live_endpoints(), 0);
    drop(registrations);
}

#[tokio::test]
async fn inspection_simulates_pending_reclamation_only_in_its_copy() {
    tokio::task::LocalSet::new()
        .run_until(reclamation_scenario())
        .await;
}
async fn reclamation_scenario() {
    let root = tempfile::tempdir().unwrap();
    let calls = Rc::new(Cell::new(0));
    let mut snapshot = Snapshot {
        next_id: 2,
        ..Default::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "reader".into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: root.path().into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    snapshot.sessions.insert(
        2,
        Session {
            id: 2,
            messages: vec![
                Message::text("user", "ORIGINAL_PRIVATE_SENTINEL".repeat(100)),
                Message::text("assistant", "tail ".repeat(3000)),
            ],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: RecoveryState::default(),
        },
    );
    let mut config = AgentSettings::demo();
    config.roles[1].tools = vec!["ctx_reduce".into()];
    let client = start(
        config.clone(),
        models(calls.clone(), false),
        Tools::default(),
        Journal::memory(),
        snapshot,
    )
    .unwrap()
    .client;
    let turn = client
        .command(Command::SendMessage {
            agent: 1,
            text: "inspect task\nno replay".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let mut snapshot = completed(&client, turn).await;
    client.shutdown().await.unwrap();
    let session = snapshot.sessions.get_mut(&2).unwrap();
    synchronize(session).unwrap();
    let source = session.recovery.sources[0].reference.clone();
    session
        .recovery
        .reduce(&session.messages, source, session.context_revision)
        .unwrap();
    session.recovery.materialized.as_mut().unwrap().last_used_ms = 0;
    let baseline_calls = calls.get();
    let client = start(
        config,
        models(calls.clone(), false),
        Tools::default(),
        Journal::memory(),
        snapshot,
    )
    .unwrap()
    .client;
    client.durable_snapshot().await.unwrap();
    let before = client.snapshot().await.unwrap();
    let report = client
        .inspect_context(ContextInspectionRequest {
            agent: 1,
            draft: None,
        })
        .await
        .unwrap();
    assert_eq!(report.would_apply, 1);
    assert!(
        !report
            .request
            .unwrap()
            .messages
            .iter()
            .any(|message| message
                .content
                .contains("ORIGINAL_PRIVATE_SENTINEL"))
    );
    let after = client.snapshot().await.unwrap();
    assert_eq!(calls.get(), baseline_calls);
    assert_eq!(after.sequence, before.sequence);
    assert_eq!(
        serde_json::to_value(&after.sessions).unwrap(),
        serde_json::to_value(&before.sessions).unwrap()
    );
    assert!(matches!(
        after.sessions[&2].recovery.operations[0].status,
        ProjectionStatus::Pending
    ));
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn active_inspection_uses_actual_run_without_starting_another_generation()
{
    tokio::task::LocalSet::new()
        .run_until(active_scenario())
        .await;
}
async fn active_scenario() {
    let root = tempfile::tempdir().unwrap();
    let calls = Rc::new(Cell::new(0));
    let client = start(
        AgentSettings::demo(),
        models(calls.clone(), true),
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = create_agent(&client, root.path()).await;
    let task = assign(&client, agent).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while calls.get() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let before = client.snapshot().await.unwrap();
    let report = tokio::time::timeout(
        Duration::from_secs(3),
        client.inspect_context(ContextInspectionRequest { agent, draft: None }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(report.task, Some(task));
    assert!(report.run.is_some());
    assert!(
        report
            .request
            .unwrap()
            .messages
            .last()
            .unwrap()
            .content
            .contains(&format!("Current Run ID: {}", report.run.unwrap()))
    );
    assert_eq!(calls.get(), 1);
    let after = client.snapshot().await.unwrap();
    assert_eq!(after.sequence, before.sequence);
    assert_eq!(after.runs.len(), 1);
    client
        .command(Command::CancelCurrent { agent })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), client.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(client.application().executor().live_endpoints(), 0);
}

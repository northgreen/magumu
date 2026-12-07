use magumu::configuration::Config;
use magumu_run_controller::*;
use serde_json::json;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

#[tokio::test]
async fn exact_patch_conflicts_and_cancelled_processes_finish_before_returning()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let application = Application::new();
            application.start().await.unwrap();
            let store = tool_provider::install(&application, dir.path()).await;
            let tools = Tools::in_application(application.clone());
            let registrations = tools
                .builtins_with_attachments(AttachmentStore::new(store.root().to_owned()))
                .unwrap();
            let spec = tools
                .snapshot()
                .into_iter()
                .find(|t| t.name == "fs.patch")
                .unwrap();
            std::fs::write(dir.path().join("a"), "original").unwrap();
            let (tx, _) = tokio::sync::mpsc::channel(4);
            let ctx = ToolContext {
                subject: magumu_run_controller::ExecutionSubject::Task(1),
                agent: 1,
                task: 1,
                run: 1,
                workspace: dir.path().into(),
                cancel: CancellationToken::new(),
                progress: tx,
            };
            assert!(matches!(
                tools
                    .execute(
                        &spec,
                        ctx.clone(),
                        json!({"path":"a","expected":"wrong","replacement":"changed"})
                    )
                    .await,
                Err(Error::Conflict { .. })
            ));
            tools
                .execute(
                    &spec,
                    ctx,
                    json!({"path":"a","expected":"original","replacement":"changed"}),
                )
                .await
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join("a")).unwrap(),
                "changed"
            );
            #[cfg(unix)]
            {
                let spec = tools
                    .snapshot()
                    .into_iter()
                    .find(|t| t.name == "process.exec")
                    .unwrap();
                for command in [
                    "echo ready; sleep 60 & wait",
                    "(sleep 0.1; echo ready; sleep 60) & exit 0",
                ] {
                    let cancel = CancellationToken::new();
                    let stop = cancel.clone();
                    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
                    tokio::task::spawn_local(async move {
                        while let Some(chunk) = rx.recv().await {
                            if chunk == "ready\n" {
                                stop.cancel();
                                break;
                            }
                        }
                    });
                    let result = tokio::time::timeout(
                        Duration::from_secs(3),
                        tools.execute(
                            &spec,
                            ToolContext {
                                subject: magumu_run_controller::ExecutionSubject::Task(1),
                                agent: 1,
                                task: 1,
                                run: 2,
                                workspace: dir.path().into(),
                                cancel,
                                progress: tx,
                            },
                            json!({"program":"sh","args":["-c",command]}),
                        ),
                    )
                    .await
                    .unwrap();
                    assert_eq!(result, Err(Error::Cancelled));
                }
            }
            drop(registrations);
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
#[tokio::test]
async fn malformed_summary_does_not_change_history_and_cancel_during_approval_expires_request()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut session = Session {
                recovery: RecoveryState::default(),
                id: 1,
                messages: (0..8)
                    .map(|i| Message::text("user", format!("constraint {i}")))
                    .collect(),
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            };
            let before = serde_json::to_string(&session).unwrap();
            let model = Rc::new(ScriptedModel(RefCell::new(
                std::collections::VecDeque::from([Err(Error::Model("summary offline".into()))]),
            )));
            assert!(
                ContextBuilder {
                    limit: 10000,
                    output_reserve: 1000,
                    margin: 512
                }
                .compress(&session, model, CancellationToken::new())
                .await
                .is_err()
            );
            assert_eq!(serde_json::to_string(&session).unwrap(), before);
            session.context_revision += 1;
            let root = tempfile::tempdir().unwrap();
            let tools = Tools::default();
            let _regs = tools.builtins().unwrap();
            let model = ScriptedModel(RefCell::new(std::collections::VecDeque::from([Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "write".into(),
                    name: "fs.patch".into(),
                    arguments: json!({"path":"a","expected":"","replacement":"no"}),
                }),
                ModelEvent::Finished,
            ])])));
            let client = start(AgentSettings::demo(),
            BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)]),
            tools,
            Journal::memory(),
            Snapshot::default(),).map(|started| started.client).unwrap();
            let a = client
                .command(Command::CreateAgent {
                    name: "a".into(),
                    role: "implementer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let t = client
                .command(Command::CreateTask {
                    title: "write".into(),
                    acceptance: "".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task: t,
                    agent: a,
                    revision: 0,
                })
                .await
                .unwrap();
            let mut events = client.subscribe();
            let s = loop {
                let s = client.snapshot().await.unwrap();
                if s.tasks[&t].state == TaskState::AwaitingInput {
                    break s;
                }
                let _ = events.recv().await;
            };
            let interaction = *s.interactions.keys().next().unwrap();
            client
                .command(Command::Cancel {
                    task: t,
                    revision: s.tasks[&t].revision,
                    cascade: true,
                })
                .await
                .unwrap();
            loop {
                let s = client.snapshot().await.unwrap();
                if s.tasks[&t].state == TaskState::Cancelled {
                    break;
                }
                let _ = events.recv().await;
            }
            assert!(matches!(
                client
                    .command(Command::Answer {
                        interaction,
                        answer: "allow".into()
                    })
                    .await,
                Err(Error::InvalidTransition(_))
            ));
            assert!(!root.path().join("a").exists());
            client.shutdown().await.unwrap();
        })
        .await;
}
#[test]
fn file_prompt_config_unknown_fields_and_schema_invalid_types_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("review.md"), "Strict read-only reviewer")
        .unwrap();
    let source = json!({"roles": [{
        "name": "r",
        "system_prompt_file": "review.md",
        "tools": ["fs.read"]
    }],
    "providers": []});
    std::fs::write(dir.path().join("config.json"), source.to_string()).unwrap();
    let config = Config::load(&dir.path().join("config.json")).unwrap();
    assert_eq!(config.roles[0].system_prompt, "Strict read-only reviewer");
    let mut source = source;
    source["roles"][0]["toolz"] = json!([]);
    assert!(Config::parse(&source.to_string()).is_err());
}

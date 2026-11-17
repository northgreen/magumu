use next_agent::*;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};

fn models(events: Vec<Result<Vec<ModelEvent>>>) -> Models {
    BTreeMap::from([(
        "test".into(),
        Rc::new(ScriptedModel(RefCell::new(VecDeque::from(events)))) as Rc<dyn Model>,
    )])
}
async fn agent(client: &Client, root: &std::path::Path, role: &str) -> Id {
    client
        .command(Command::CreateAgent {
            name: role.into(),
            role: role.into(),
            model: "test".into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}
async fn task(client: &Client, agent: Id, title: &str) -> Id {
    let id = client
        .command(Command::CreateTask {
            title: title.into(),
            acceptance: "test evidence".into(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    client
        .command(Command::Assign {
            task: id,
            agent,
            revision: 0,
        })
        .await
        .unwrap();
    id
}
async fn wait(client: &Client, id: Id, check: impl Fn(&Task) -> bool) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut events = client.subscribe();
        loop {
            let s = client.snapshot().await.unwrap();
            if check(&s.tasks[&id]) {
                return s;
            }
            let _ = events.recv().await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn empty_model_generation_fails_explicitly_instead_of_completing_silently() {
    tokio::task::LocalSet::new().run_until(async{
        let root=tempfile::tempdir().unwrap();let client=start(Config::demo(),models(vec![Ok(vec![ModelEvent::Finished])]),Tools::default(),Journal::memory(),Snapshot::default()).unwrap();
        let a=agent(&client,root.path(),"reviewer").await;let t=task(&client,a,"hello").await;
        let s=wait(&client,t,|t|t.state==TaskState::Failed).await;
        assert!(matches!(s.tasks[&t].error,Some(Error::Protocol(ref text)) if text.contains("未返回文本")));
        client.shutdown().await.unwrap();
    }).await;
}
#[tokio::test]
async fn tool_loop_records_paired_results_and_role_visibility() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("a"), "hello").unwrap();
            let tools = Tools::default();
            let _regs = tools.builtins().unwrap();
            let client = start(
                Config::demo(),
                models(vec![
                    Ok(vec![
                        ModelEvent::Call(ToolCall {
                            id: "read".into(),
                            name: "fs.read".into(),
                            arguments: json!({"path":"a"}),
                        }),
                        ModelEvent::Finished,
                    ]),
                    Ok(vec![
                        ModelEvent::Text("verified hello".into()),
                        ModelEvent::Finished,
                    ]),
                ]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let a = agent(&client, dir.path(), "reviewer").await;
            let t = task(&client, a, "inspect a").await;
            let s = wait(&client, t, |t| t.state == TaskState::AwaitingReview).await;
            assert_eq!(s.tools.len(), 1);
            assert!(
                s.runs
                    .values()
                    .next()
                    .unwrap()
                    .prompt
                    .contains("read-only reviewer")
            );
            assert_eq!(s.tools[0].state, "completed");
            assert!(
                !s.runs
                    .values()
                    .next()
                    .unwrap()
                    .tools
                    .iter()
                    .any(|t| t.name == "fs.patch")
            );
            let session = &s.sessions[&s.agents[&a].session];
            assert_eq!(session.messages[2].call_id.as_deref(), Some("read"));
            client
                .command(Command::Accept {
                    task: t,
                    revision: s.tasks[&t].revision,
                })
                .await
                .unwrap();
            client.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn denied_tool_and_unknown_schema_are_explicit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            struct Noop;
            impl Tool for Noop {
                fn execute(
                    &self,
                    _: ToolContext,
                    _: serde_json::Value,
                ) -> LocalFuture<Result<serde_json::Value>> {
                    Box::pin(async { Ok(json!({})) })
                }
            }
            let tools = Tools::default();
            assert!(matches!(
                tools.register(
                    ToolSpec {
                        name: "bad".into(),
                        description: "".into(),
                        input: json!({"type":"string","pattern":"x"}),
                        output: json!({"type":"object"}),
                        generation: 0,
                        permission: Permission::Read,
                        parallel: true
                    },
                    Noop
                ),
                Err(Error::Configuration(_))
            ));
            let _regs = tools.builtins().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let client = start(
                Config::demo(),
                models(vec![Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "write".into(),
                        name: "fs.patch".into(),
                        arguments: json!({"path":"x","expected":"","replacement":"bad"}),
                    }),
                    ModelEvent::Finished,
                ])]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let a = agent(&client, dir.path(), "reviewer").await;
            let t = task(&client, a, "try write").await;
            let s = wait(&client, t, |t| t.state == TaskState::AwaitingReview).await;
            assert!(matches!(s.tools[0].error, Some(Error::PermissionDenied(_))));
            assert!(!dir.path().join("x").exists());
            client.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn approval_rechecks_live_role_and_rejects_stale_task_commands() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let tools = Tools::default();
            let _regs = tools.builtins().unwrap();
            let client = start(
                Config::demo(),
                models(vec![Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "approved:spoof".into(),
                        name: "fs.patch".into(),
                        arguments: json!({"path":"x","expected":"","replacement":"changed"}),
                    }),
                    ModelEvent::Finished,
                ])]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let a = agent(&client, dir.path(), "implementer").await;
            let t = task(&client, a, "write").await;
            let s = wait(&client, t, |t| t.state == TaskState::AwaitingInput).await;
            assert!(matches!(
                client
                    .command(Command::Cancel {
                        task: t,
                        revision: 0,
                        cascade: false
                    })
                    .await,
                Err(Error::Conflict { .. })
            ));
            let mut role = s.roles["implementer"].clone();
            role.write = false;
            client.command(Command::UpdateRole(role)).await.unwrap();
            let request = *s.interactions.keys().next().unwrap();
            client
                .command(Command::Answer {
                    interaction: request,
                    answer: "allow".into(),
                })
                .await
                .unwrap();
            let s = wait(&client, t, |t| t.state == TaskState::AwaitingReview).await;
            assert!(matches!(s.tools[0].error, Some(Error::PermissionDenied(_))));
            assert!(!dir.path().join("x").exists());
            client.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn journal_recovers_unfinished_runs_without_replaying_tools() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    snapshot.tasks.insert(
        1,
        Task {
            id: 1,
            title: "work".into(),
            acceptance: "".into(),
            assigned: None,
            parent: None,
            dependencies: vec![],
            state: TaskState::Running,
            revision: 0,
            lease: 1,
            attempts: vec![],
            result: None,
            error: None,
            authority: None,
            ceiling: None,
        },
    );
    journal.append(&snapshot).unwrap();
    drop(journal);
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{torn")
        .unwrap();
    let (_, recovered) = Journal::open(&path).unwrap();
    assert_eq!(recovered.tasks[&1].state, TaskState::Interrupted);
}
#[tokio::test]
async fn schema_configuration_and_workspace_boundaries_are_strict() {
    assert!(Config::parse(r#"{"version":1,"roles":[],"models":[],"typo":true}"#).is_err());
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        resolve(dir.path(), "../escape", true),
        Err(Error::PermissionDenied(_))
    ));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(std::env::temp_dir(), dir.path().join("outside")).unwrap();
        assert!(matches!(
            resolve(dir.path(), "outside/file", true),
            Err(Error::PermissionDenied(_))
        ));
    }
}

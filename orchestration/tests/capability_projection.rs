//! 异步上下文等待期间撤组：旧候选拒绝，模型只能收到重建后的选择。
use composition_compat::{Effect, ExportObject, Object};
use magumu_orchestration::*;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};
use tokio::sync::Notify;

struct Recorder(Rc<RefCell<Vec<Vec<String>>>>);
impl Model for Recorder {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0
            .borrow_mut()
            .push(request.tools.iter().map(|tool| tool.name.clone()).collect());
        ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
            ModelEvent::Text("完成".into()),
            ModelEvent::Finished,
        ])])))
        .generate(request, events, cancel)
    }
}
#[tokio::test]
async fn revocation_during_projection_rejects_candidate_before_model_generation()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            for update_members in [None, Some(false), Some(true)] {
                let dynamic = update_members.is_some();
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    let app = Application::new();
                    app.start().await.unwrap();
                    let started = Rc::new(Notify::new());
                    let release = Rc::new(Notify::new());
                    let calls = Rc::new(Cell::new(0));
                    let (host, start, finish, count) =
                        (app.clone(), started.clone(), release.clone(), calls.clone());
                    app.provide(components::context::contract(), move |owner, executor| {
                        let (host, start, finish, count) =
                            (host.clone(), start.clone(), finish.clone(), count.clone());
                        Box::pin(async move {
                            let default = Rc::new(components::context::ContextService::new(host))
                                .export(&executor, owner.clone())?;
                            Object::export(
                                &executor,
                                owner,
                                components::context::contract(),
                                move |context, method, arguments| {
                                    let (default, start, finish, count) = (
                                        default.clone(),
                                        start.clone(),
                                        finish.clone(),
                                        count.clone(),
                                    );
                                    Box::pin(async move {
                                        if method == "project" {
                                            let previous = count.get();
                                            count.set(previous + 1);
                                            if previous == 0 {
                                                start.notify_one();
                                                finish.notified().await;
                                            }
                                        }
                                        Ok(Effect::read(
                                            default.invoke(&context, &method, arguments).await?,
                                        ))
                                    })
                                },
                            )
                        })
                    })
                    .await
                    .unwrap();
                    let captured = Rc::new(RefCell::new(Vec::new()));
                    let mut config = AgentSettings::demo();
                    config.roles[0].tools.clear();
                    config.roles[0].capabilities = vec!["builtin.read".into()];
                    if dynamic {
                        config.external_capabilities = vec!["mcp.projection".into()];
                        config.roles[0].capabilities = config.external_capabilities.clone();
                    }
                    let mut revoked = config.roles[0].clone();
                    revoked.capabilities.clear();
                    let tools = Tools::in_application(app.clone());
                    let _registrations = tools.builtins().unwrap();
                    let client = start_in_application(
                        app.clone(),
                        config,
                        BTreeMap::from([(
                            "test".into(),
                            Rc::new(Recorder(captured.clone())) as Rc<dyn Model>,
                        )]),
                        tools,
                        Journal::memory(),
                        Snapshot::default(),
                    )
                    .unwrap();
                    client.snapshot().await.unwrap();
                    let owner = if dynamic {
                        let owner = app
                            .scope(
                                "mcp.projection",
                                vec![capability::service::INTERFACE.into()],
                            )
                            .await
                            .unwrap();
                        let revision = register_projection(&owner, &["fs.read"]).await;
                        client
                            .command(Command::ApproveCapability {
                                name: "mcp.projection".into(),
                                revision,
                            })
                            .await
                            .unwrap();
                        Some(owner)
                    } else {
                        None
                    };
                    let root = tempfile::tempdir().unwrap();
                    let agent = client
                        .command(Command::CreateAgent {
                            name: "异步投影".into(),
                            role: "implementer".into(),
                            model: "test".into(),
                            workspace: root.path().into(),
                        })
                        .await
                        .unwrap();
                    let task = client
                        .command(Command::SendMessage {
                            agent,
                            text: "撤组".into(),
                            blocks: vec![],
                        })
                        .await
                        .unwrap();
                    started.notified().await;
                    let revision = if let Some(owner) = &owner {
                        // 同集合的新来源也必须拒绝投影中的旧候选。
                        let members: &[&str] = if update_members == Some(true) {
                            &["fs.read", "fs.list"]
                        } else {
                            &["fs.read"]
                        };
                        let revision = register_projection(owner, members)
                            .await;
                        client
                            .command(Command::ApproveCapability {
                                name: "mcp.projection".into(),
                                revision,
                            })
                            .await
                            .unwrap();
                        Some(revision)
                    } else {
                        client.command(Command::UpdateRole(revoked)).await.unwrap();
                        None
                    };
                    release.notify_one();
                    let mut events = client.subscribe();
                    let snapshot = loop {
                        let snapshot = client.snapshot().await.unwrap();
                        if matches!(
                            snapshot.turns[&task].execution.state,
                            TaskState::Completed | TaskState::Failed
                        ) {
                            break snapshot;
                        }
                        events.recv().await.unwrap();
                    };
                    assert_eq!(
                        snapshot.turns[&task].execution.state,
                        TaskState::Completed,
                        "{:?}",
                        snapshot.turns[&task].execution.error
                    );
                    assert!(calls.get() >= 2);
                    let selected = &snapshot.runs.values().next().unwrap().requests[0].selection;
                    if let Some(revision) = revision {
                        let expected = if update_members == Some(true) {
                            vec!["fs.read", "fs.list"]
                        } else {
                            vec!["fs.read"]
                        };
                        let names: Vec<_> = selected.tools.iter()
                            .map(|tool| tool.name.as_str()).collect();
                        assert_eq!(names, expected);
                        assert_eq!(*captured.borrow(), vec![expected]);
                        assert!(
                            selected
                                .tools
                                .iter()
                                .all(|tool| tool.sources[0][0].revision == revision)
                        );
                    } else {
                        assert_eq!(*captured.borrow(), vec![Vec::<String>::new()]);
                        assert!(selected.tools.is_empty());
                    }
                    if let Some(owner) = owner {
                        owner.close().await.unwrap();
                    }
                    client.shutdown().await.unwrap();
                    app.shutdown().await.unwrap();
                })
                .await
                .unwrap();
            }
        })
        .await;
}

async fn register_projection(
    owner: &composition_host::Scope,
    tools: &[&str],
) -> u64 {
    let api = capability::service::CapabilityServiceClient::new(
        owner.require(capability::service::INTERFACE).await.unwrap(),
        owner.context(),
    )
    .unwrap();
    api.register(capability::Definition {
        name: "mcp.projection".into(),
        description: "投影期间改修订".into(),
        members: tools
            .iter()
            .map(|name| capability::Member::Tool((*name).into()))
            .collect(),
    })
    .await
    .unwrap()
    .unwrap()
}

use composition_compat::{Effect, Object, language};
use magumu_run_controller::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
#[allow(dead_code)]
#[path = "../../test-support/language.rs"]
mod runtime;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

#[tokio::test]
async fn preparation_revocation_prevents_tool_registration() {
    tokio::task::LocalSet::new()
        .run_until(preparation_revocation())
        .await;
}

async fn preparation_revocation() {
    let app = Application::new();
    // 先创建应用根作用域，再安装工具提供者。
    app.start().await.unwrap();
    let _attachments = tool_provider::temporary(&app).await;
    let root = runtime::root(&app).await;
    let started = Rc::new(tokio::sync::Notify::new());
    let release = Rc::new(tokio::sync::Notify::new());
    let (start, finish) = (started.clone(), release.clone());
    app.provide(language::contract("lua", 2), move |owner, executor| {
        let (root, start, finish) =
            (root.clone(), start.clone(), finish.clone());
        Box::pin(async move {
            Object::export(
                &executor,
                owner,
                language::contract("lua", 2),
                move |ctx, method, args| {
                    let (root, start, finish) =
                        (root.clone(), start.clone(), finish.clone());
                    Box::pin(async move {
                        if method == "prepare" {
                            start.notify_one();
                            finish.notified().await;
                        }
                        Ok(Effect::read(
                            root.invoke(&ctx, &method, args).await?,
                        ))
                    })
                },
            )
        })
    })
    .await
    .unwrap();
    let definition: LuaToolDefinition =
        serde_json::from_str(include_str!("../../app/tools/greet.json"))
            .unwrap();
    let model = ScriptedModel(RefCell::new(VecDeque::from([
        Ok(vec![
            ModelEvent::Call(ToolCall {
                id: "load".into(),
                name: "component.load".into(),
                arguments: serde_json::to_value(definition).unwrap(),
            }),
            ModelEvent::Finished,
        ]),
        Ok(vec![
            ModelEvent::Text("after denied registration".into()),
            ModelEvent::Finished,
        ]),
    ])));
    let mut config = AgentSettings::demo();
    config.roles[0]
        .tools
        .retain(|tool| tool != "component.load" && tool != "component.retire");
    config.roles[0].capabilities = vec!["builtin.components".into()];
    let mut revoked = config.roles[0].clone();
    revoked.capabilities.clear();
    let client = start_in_application(
        app.clone(),
        config,
        BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let directory = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "prepare-race".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "prepare race".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if let Some(question) = snapshot
                .interactions
                .values()
                .find(|question| question.answer.is_none())
            {
                client
                    .command(Command::Answer {
                        interaction: question.id,
                        answer: "allow".into(),
                    })
                    .await
                    .unwrap();
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();

    // 编译在协调器外等待；读取快照和撤权不能被Backend阻塞
    tokio::time::timeout(Duration::from_millis(500), async {
        client.snapshot().await.unwrap();
        client.command(Command::UpdateRole(revoked)).await.unwrap();
    })
    .await
    .unwrap();
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.turns[&turn].execution.state == TaskState::Completed {
                assert!(
                    !snapshot
                        .catalog
                        .iter()
                        .any(|tool| tool.name == "lua.greet")
                );
                assert!(snapshot.lua_tools.is_empty());
                assert!(snapshot.tools.iter().any(|tool| matches!(
                    &tool.error,
                    Some(Error::PermissionRejected(
                        permission::PermissionDenied {
                            kind: permission::DenialKind::Stale,
                            ..
                        }
                    ))
                )));
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}

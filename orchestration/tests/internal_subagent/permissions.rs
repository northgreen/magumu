//! 子角色免确认时，祖先仍须逐层满足确认策略。
use super::*;
use std::collections::VecDeque;
#[path = "../../../test-support/tool_provider.rs"]
pub(super) mod tool_provider;

pub(super) async fn wait_for(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let state = client.snapshot().await.unwrap();
            if predicate(&state) {
                return state;
            }
            events.recv().await.unwrap();
        }
    })
    .await;
    match result {
        Ok(state) => state,
        Err(error) => {
            let state = client.snapshot().await.unwrap();
            panic!(
                "子域等待超时：{error}；交互：{:?}；工具：{:?}",
                state.interactions, state.tools,
            );
        }
    }
}

fn writer() -> Rc<dyn Model> {
    Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
        Ok(vec![
            ModelEvent::Call(ToolCall {
                id: "child-write".into(),
                name: "fs.patch".into(),
                arguments: json!({
                    "path": "file", "expected": "before",
                    "replacement": "after",
                }),
            }),
            ModelEvent::Finished,
        ]),
        Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
    ]))))
}

#[tokio::test]
async fn parent_confirmation_survives_child_opt_out() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("file");
            std::fs::write(&file, "before").unwrap();
            let mut config = temp_workspace_config();
            let mut child_role = config.roles[0].clone();
            child_role.name = "writer".into();
            child_role.confirm_write = false;
            config.roles.push(child_role);
            let app = Application::new();
            // 先创建应用根作用域，再安装工具提供者。
            app.start().await.unwrap();
            tool_provider::install(&app, root.path()).await;
            let tools = Tools::in_application(app.clone());
            let store = AttachmentStore::new(root.path().join("attachments"));
            let _registrations =
                tools.builtins_with_attachments(store).unwrap();
            let client = start_in_application(
                app.clone(),
                config,
                BTreeMap::from([
                    (
                        "parent".into(),
                        Rc::new(Parent(
                            Rc::new(RefCell::new(vec![])),
                            json!({
                                "role": "writer", "model": "writer",
                                "tools": ["fs.patch"], "prompt": "write file",
                            }),
                        )) as Rc<dyn Model>,
                    ),
                    ("writer".into(), writer()),
                ]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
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
            client
                .command(Command::SendMessage {
                    agent,
                    text: "parent confirmation".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let state = wait_for(&client, |s| !s.interactions.is_empty()).await;
            let spawn = state.interactions.values().next().unwrap();
            client
                .command(Command::Answer {
                    interaction: spawn.id,
                    answer: "allow".into(),
                })
                .await
                .unwrap();
            let state = wait_for(&client, |s| {
                s.interactions.values().any(|i| i.answer.is_none())
                    || s.agents[&agent].current.is_none()
            })
            .await;
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                "before",
                "批准 subagent 创建不能批准子域 fs.patch",
            );
            let approval = state
                .interactions
                .values()
                .find(|i| i.answer.is_none())
                .expect("子写入须单独确认");
            assert_ne!(approval.run, spawn.run);
            client
                .command(Command::Answer {
                    interaction: approval.id,
                    answer: "allow".into(),
                })
                .await
                .unwrap();
            wait_for(&client, |s| s.agents[&agent].current.is_none()).await;
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "after");
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

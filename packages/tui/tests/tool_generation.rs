//! 同名工具换代后，原始结果和历史展示仍绑定原代次；新展示器不能解释旧结果
use composition_compat::{Effect, Object, Value};
use composition_host::Application;
use magumu_run_controller::{
    Journal, Model, ModelEvent, ScriptedModel, ToolCall, Tools,
    start_in_application,
};
use magumu_run_controller::{Tool, ToolContext};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
struct Sample(&'static str);
impl Tool for Sample {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let label = self.0;
        Box::pin(async move { Ok(json!({"marker":label})) })
    }
}
fn spec() -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: "sample.read".into(),
        description: "sample".into(),
        input: json!({"type":"object"}),
        output: json!({"type":"object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: true,
    }
}
async fn execute(client: &Client, agent: Id, expected: usize) {
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: format!("generation {expected}\noriginal data"),
            blocks: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            assert_ne!(
                snapshot.turns[&turn].execution.state,
                TaskState::Failed
            );
            if snapshot.tools.len() == expected
                && snapshot.agents[&agent].current.is_none()
                && snapshot.turns[&turn].execution.state == TaskState::Completed
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn refresh(desktop: &DesktopSession, client: &Client) -> String {
    // 强制经过持久化形态往返，不依赖任何进程内对象/注册句柄恢复旧代次
    let recovered: Snapshot = serde_json::from_slice(
        &serde_json::to_vec(&client.snapshot().await.unwrap()).unwrap(),
    )
    .unwrap();
    desktop
        .dispatch(InputAction::Snapshot(Box::new(recovered)))
        .await
        .unwrap();
    desktop
        .dispatch(InputAction::Prepare {
            width: 120,
            height: 40,
        })
        .await
        .unwrap();
    desktop
        .inspect()
        .await
        .unwrap()
        .buffers
        .into_iter()
        .map(|buffer| buffer.text)
        .collect::<Vec<_>>()
        .join("\n")
}
#[tokio::test]
async fn new_generation_presenter_never_receives_old_results_even_after_snapshot_restore()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let tools = Tools::in_application(app.clone());
            let original = tools
                .register(spec(), Sample("ORIGINAL_GENERATION"))
                .unwrap();
            let old = tools
                .snapshot()
                .into_iter()
                .find(|tool| tool.name == "sample.read")
                .expect("原工具必须以精确名称登记");
            let mut config = magumu_run_controller::AgentSettings::demo();
            config
                .roles
                .iter_mut()
                .find(|role| role.name == "reviewer")
                .unwrap()
                .tools
                .push(old.name.clone());
            let responses = (0..2)
                .flat_map(|_| {
                    [
                        Ok(vec![
                            ModelEvent::Call(ToolCall {
                                id: "reused".into(),
                                name: "sample.read".into(),
                                arguments: json!({}),
                            }),
                            ModelEvent::Finished,
                        ]),
                        Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
                    ]
                })
                .collect::<VecDeque<_>>();
            let directory = tempfile::tempdir().unwrap();
            let (journal, restored) =
                Journal::open(&directory.path().join("generation.jsonl")).unwrap();
            let magumu_run_controller::StartedSession { client, runtime: _runtime } = start_in_application(
                app.clone(),
                config,
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(ScriptedModel(RefCell::new(responses))) as Rc<dyn Model>,
                )]),
                tools.clone(),
                journal,
                restored,
            ).unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "reader".into(),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            execute(&client, agent, 1).await;
            drop(original);
            let _replacement = tools
                .register(spec(), Sample("NEW_GENERATION_RAW"))
                .unwrap();
            let new = tools
                .snapshot()
                .into_iter()
                .find(|tool| tool.name == old.name)
                .expect("新代次必须仍属于同一精确工具");
            assert_eq!(old.name, new.name);
            assert_ne!(old.generation, new.generation);
            execute(&client, agent, 2).await;
            refresh(&desktop, &client).await;
            let interface = magumu_tui::components::tool_presenters::bindings::interface(&new);
            let scope = app
                .scope_root(
                    "new.presenter",
                    vec!["ui.tool_presenters/v2".into(), interface.clone()],
                )
                .await
                .unwrap();
            let count = Rc::new(Cell::new(0));
            let called = count.clone();
            let handler = Object::export(
                &app.executor(),
                scope.context(),
                magumu_tui::components::tool_presenters::presenter_contract(),
                move |_, _, args| {
                    use composition_compat::ComponentValue;
                    let request = magumu_tui::components::tool_presenters::Request::from_value(
                        args[0].clone(),
                    )
                    .unwrap();
                    request.validate().unwrap();
                    assert_eq!(request.execution.tool_generation, new.generation);
                    assert_eq!(
                        request.execution.output.as_ref().unwrap()["marker"],
                        "NEW_GENERATION_RAW"
                    );
                    called.set(called.get() + 1);
                    Box::pin(async {
                        Ok(Effect::read(
                            magumu_tui::components::Document::text("NEW_RENDERER_ONLY")
                                .into_value()?,
                        ))
                    })
                },
            )
            .unwrap();
            let registry = scope.require("ui.tool_presenters/v2").await.unwrap();
            let binding = scope.require(&interface).await.unwrap();
            use composition_compat::ComponentValue;
            let wrong = magumu_tui::components::tool_presenters::Registration {
                tool: "sample.read".into(),
                generation: old.generation,
            }
            .into_value()
            .unwrap();
            assert!(
                scope
                    .call(
                        &registry,
                        "register",
                        vec![
                            wrong,
                            Value::Object(binding.clone()),
                            Value::Object(handler.clone())
                        ]
                    )
                    .await
                    .is_err()
            );
            scope
                .call(
                    &registry,
                    "register",
                    vec![
                        magumu_tui::components::tool_presenters::Registration {
                            tool: "sample.read".into(),
                            generation: new.generation,
                        }
                        .into_value()
                        .unwrap(),
                        Value::Object(binding),
                        Value::Object(handler),
                    ],
                )
                .await
                .unwrap();
            // 模拟另一次进程恢复时计数器复用同一个generation：只有来源标签能区分两者
            let mut recovered = client.snapshot().await.unwrap();
            recovered.tools[0].tool_generation = new.generation;
            recovered.tools[0].tool_session = Some("previous-process".into());
            for tool in &mut recovered
                .runs
                .get_mut(&recovered.tools[0].run)
                .unwrap()
                .tools
            {
                tool.generation = new.generation;
            }
            desktop
                .dispatch(InputAction::Snapshot(Box::new(recovered)))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 40,
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let text = desktop.inspect().await.unwrap().buffers
                        .into_iter().map(|buffer| buffer.text)
                        .collect::<Vec<_>>().join("\n");
                    if text.contains("ORIGINAL_GENERATION")
                        && text.contains("NEW_RENDERER_ONLY")
                    {
                        break;
                    }
                    desktop.dispatch(InputAction::Prepare {
                        width: 120, height: 40,
                    }).await.unwrap();
                    tokio::task::yield_now().await;
                }
            }).await.expect("历史页应显示旧结果和当前代次的展示");
            assert_eq!(count.get(), 1);
            let source = client.snapshot().await.unwrap().tools[0].clone();
            desktop
                .dispatch(InputAction::Invoke {
                    action: "ui.tool.details".into(),
                    args: json!({"run":source.run,"call":source.id}),
                })
                .await
                .unwrap();
            refresh(&desktop, &client).await;
            assert_eq!(count.get(), 1, "旧调用的detail也不能交给新展示器");
            assert_eq!(client.snapshot().await.unwrap().runs.len(), 2);
            scope.close().await.unwrap();
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await
}

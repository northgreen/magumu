use composition_compat::{Definition, Loader};
use composition_core::View;
use magumu_run_controller::*;
use std::{collections::BTreeMap, time::Duration};
#[tokio::test]
async fn application_shutdown_cancels_an_approval_wait_before_retiring_the_coordinator()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let application = Application::new();
        application.start().await.unwrap();
        let tools = Tools::in_application(application.clone());
        let _builtins = tools.builtins().unwrap();
        let model = std::rc::Rc::new(ScriptedModel(std::cell::RefCell::new(
            std::collections::VecDeque::from([Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "write".into(),
                    name: "fs.patch".into(),
                    arguments: serde_json::json!({
                        "path": "not-created",
                        "expected": "",
                        "replacement": "must not write"
                    }),
                }),
                ModelEvent::Finished,
            ])]),
        ))) as std::rc::Rc<dyn Model>;
        let root = tempfile::tempdir().unwrap();
        let client = start_in_application(
            application.clone(),
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), model)]),
            tools,
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let agent = client
            .command(Command::CreateAgent {
                name: "pending".into(),
                role: "implementer".into(),
                model: "test".into(),
                workspace: root.path().into(),
            })
            .await
            .unwrap();
        let task = client
            .command(Command::SendMessage {
                agent,
                text: "needs approval".into(),
                blocks: vec![],
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if client.snapshot().await.unwrap().turns[&task]
                    .execution
                    .state
                    == TaskState::AwaitingInput
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(3), application.shutdown())
            .await
            .unwrap()
            .unwrap();
        assert!(!root.path().join("not-created").exists());
        assert_eq!(application.executor().live_endpoints(), 0);
    }
}
#[tokio::test]
async fn ordinary_agent_uses_a_lua_model_component_and_keeps_the_same_coordinator()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let application = Application::new();
        application.start().await.unwrap();
        let alias = "test";
        let descriptor = components::model::contract(alias);
        let interface = application
            .interfaces()
            .declare_contract(descriptor)
            .unwrap();
        let mut loader =
            Loader::new(application.executor(), application.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let source = format!(
            r#"return function(ctx)
        local saw_request=false
        local service=ctx:object(ctx:describe('{interface}'),{{
            generate=function(args)
                assert(saw_request,'生成前必须计数冻结请求')
                local observer=args[2]
                observer:push(ctx:variant('agent.model_event/v3','Text',{{
                    text='来自Lua模型组件的真实回复',
                }}))
                observer:push(ctx:variant(
                    'agent.model_event/v3','Finished',{{}}
                ))
                return ctx:variant('Result','ok',nil)
            end,
            tokens=function(args)
                local input=args[1]
                assert(input.case=='Messages' or input.case=='Tools'
                    or input.case=='Request')
                if input.case=='Request' then
                    assert(type(input.value.messages)=='table')
                    assert(type(input.value.tools)=='table')
                    saw_request=true
                end
                return ctx:integer('1',false)
            end
        }})
        ctx:provide('{interface}',function() return service end)
    end"#
        );
        application
            .mount(
                loader
                    .load(Definition {
                        name: "lua-model".into(),
                        backend: "lua".into(),
                        source,
                        inject: vec![],
                        provide: vec![interface],
                    })
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let client = start_in_application(
            application.clone(),
            AgentSettings::demo(),
            BTreeMap::from([(
                alias.into(),
                components::model::client(application.clone(), alias),
            )]),
            Tools::default(),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let agent = client
            .command(Command::CreateAgent {
                name: "lua-backed".into(),
                role: "reviewer".into(),
                model: alias.into(),
                workspace: root.path().into(),
            })
            .await
            .unwrap();
        for title in ["第一条消息", "第二条消息"] {
            let task = client
                .command(Command::SendMessage {
                    agent,
                    text: title.into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let snapshot =
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let snapshot = client.snapshot().await.unwrap();
                        if matches!(
                            snapshot.turns[&task].execution.state,
                            TaskState::Completed | TaskState::Failed
                        ) {
                            break snapshot;
                        }
                        tokio::task::yield_now().await
                    }
                })
                .await;
            let snapshot = match snapshot {
                Ok(snapshot) => snapshot,
                Err(_) => panic!(
                    "任务未终止：{:?}；内核：{:?}",
                    client.snapshot().await,
                    application.status().await
                ),
            };
            assert_eq!(
                snapshot.turns[&task].execution.state,
                TaskState::Completed,
                "{:?}",
                snapshot.turns[&task].execution.error
            );
            let run = *snapshot.turns[&task].execution.attempts.last().unwrap();
            assert_eq!(snapshot.runs[&run].text, "来自Lua模型组件的真实回复");
        }
        assert_eq!(client.snapshot().await.unwrap().agents.len(), 1);
        client.shutdown().await.unwrap();
        application.shutdown().await.unwrap();
        assert_eq!(application.executor().live_endpoints(), 0);
    }
}

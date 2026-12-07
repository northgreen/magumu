use composition_compat::{Definition, Loader};
use magumu_run_controller::*;
use tokio_util::sync::CancellationToken;
#[tokio::test]
async fn one_lua_api_type_serves_two_providers_and_rejects_unapproved_parameters()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        let contract = components::adapter::contract(
            "lua-api",
            components::adapter::ADAPTER_PROTOCOL_MAJOR,
        );
        let interface = contract.interface.key();
        app.interfaces().declare_contract(contract).unwrap();
        let source = format!(
            r#"return function(ctx)
        local adapter=ctx:object(ctx:describe('{interface}'),{{
        describe=function(args)
          local capabilities=ctx:record('agent.adapter_capabilities/v2',{{
            thinking={{ctx:variant('knowledge.thinking/v1','High',{{}})}},
            input={{'text'}}, tools=false,
            token_count=ctx:variant('agent.token_counting/v1','Conservative',{{}}),
            authentication=setmetatable({{}},{{__composition_list=true}})
          }})
          return ctx:record('agent.adapter_descriptor/v1',{{
            capabilities=capabilities,
            options={{description='不接受连接选项',type='object',additionalProperties=false}},
            parameters={{description='模型参数',type='object',
              properties={{style={{description='返回文本的风格',type='string'}}}},
              additionalProperties=false}}
          }})
        end,
        open=function(args)
          local config=args[1]
          assert(config.model.model~='broken','invalid model configuration')
          local model=ctx:object(ctx:describe('api.model_client/v6'),{{
        tokens=function(args)return ctx:integer('1',false)end,
        generate=function(args)
          local request=args[1]
          assert(request.thinking.case=='none' or
            request.thinking.value.case=='High')
          assert(request.output_limit.case=='some')
          assert(tostring(request.output_limit.value)=='128')
          args[2]:push(ctx:variant('agent.model_event/v3','Text',{{
            text=config.provider.name..':'..config.model.model..':'..
              config.model.parameters.style
          }}))
          args[2]:push(ctx:variant('agent.model_event/v3','Finished',{{}}))
          return ctx:variant('Result','ok',nil)
        end
        }})return ctx:variant('Result','ok',model)end
        }});ctx:provide('{interface}',function()return adapter end)end"#
        );
        let mut loader = Loader::new(app.executor(), app.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let id = app
            .mount(
                loader
                    .load(Definition {
                        name: "lua-adapter".into(),
                        backend: "lua".into(),
                        source,
                        inject: vec![],
                        provide: vec![interface.clone()],
                    })
                    .unwrap(),
                composition_core::View::default(),
            )
            .await
            .unwrap();
        let make = |name: &str, remote: &str| {
            serde_json::from_value::<ProviderConfig>(serde_json::json!({
                "name": name,
                "adapter": "lua-api",
                "endpoint": "lua://local",
                "models": [{
                    "name": "fast",
                    "model": remote,
                    "context_length": 8192,
                    "max_output_tokens": 512,
                    "output_limit": 128,
                    "thinking_levels": ["high"],
                    "parameters": {"style": "brief"},
                }],
            }))
            .unwrap()
        };
        let first = make("first", "remote-a");
        let second = make("second", "remote-b");
        let models = components::providers::install(
            &app,
            &[first.clone(), second.clone()],
        )
        .await
        .unwrap();
        let mut config = AgentSettings::demo();
        config.providers = vec![first.clone(), second];
        for role in &mut config.roles {
            role.tools.clear();
            // 本夹具只验证Adapter协议，为固定公共规则保留原8192模型预算。
            role.system_prompt = "只读审查".into();
        }
        let client = start_in_application(
            app.clone(),
            config,
            models.clone(),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        client.snapshot().await.unwrap();
        for (alias, expected) in [
            ("first/fast", "first:remote-a:brief"),
            ("second/fast", "second:remote-b:brief"),
        ] {
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            models[alias]
                .generate(
                    ModelRequest {
                        audit: None,
                        thinking: Some(magumu_knowledge::Thinking::High),
                        cache_key: None,
                        messages: vec![],
                        tools: vec![],
                        output_limit: Some(128),
                    },
                    tx,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(
                matches!(rx.recv().await,Some(ModelEvent::Text(text))if text==expected)
            );
        }
        let mut invalid = first.clone();
        invalid.name = "invalid".into();
        invalid.models[0].parameters = serde_json::json!({"messages":[]});
        assert!(
            components::providers::install(&app, &[invalid])
                .await
                .is_err()
        );
        assert!(
            app.provider(&components::model::interface("invalid/fast"))
                .await
                .unwrap()
                .is_none()
        );
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let tool = ToolSpec {
            default_policy: None,
            name: "test.tool".into(),
            description: "test".into(),
            input: serde_json::json!({"type":"object"}),
            output: serde_json::json!({"type":"string"}),
            generation: 0,
            permission: Permission::Read,
            parallel: true,
        };
        assert!(
            matches!(
                models["first/fast"]
                    .generate(
                        ModelRequest {
                            thinking: None,
                            audit: None,
                            cache_key: None,
                            messages: vec![],
                            tools: vec![tool],
                            output_limit: Some(128)
                        },
                        tx,
                        CancellationToken::new()
                    )
                    .await,
                Err(Error::InvalidArguments(_))
            ),
            "无工具能力的Adapter不能静默忽略工具请求"
        );
        let mut partial = first.clone();
        partial.name = "partial".into();
        let mut broken = partial.models[0].clone();
        broken.name = "broken".into();
        broken.model = "broken".into();
        partial.models.push(broken);
        assert!(
            components::providers::install(&app, &[partial])
                .await
                .is_err()
        );
        assert!(
            app.provider(&components::model::interface("partial/fast"))
                .await
                .unwrap()
                .is_none(),
            "第二个模型失败应回收已装配的第一个模型"
        );
        let directory = tempfile::tempdir().unwrap();
        let agent = client
            .command(Command::CreateAgent {
                name: "lua-api-agent".into(),
                role: "reviewer".into(),
                model: "first/fast".into(),
                workspace: directory.path().into(),
            })
            .await
            .unwrap();
        let task = client
            .command(Command::SendMessage {
                agent,
                text: "real Lua Adapter".into(),
                blocks: vec![],
            })
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let snapshot = client.snapshot().await.unwrap();
                if snapshot.turns[&task].execution.state == TaskState::Completed
                {
                    assert!(
                        snapshot
                            .runs
                            .values()
                            .any(|run| run.text == "first:remote-a:brief")
                    );
                    break;
                }
                assert_ne!(
                    snapshot.turns[&task].execution.state,
                    TaskState::Failed,
                    "Lua Adapter Turn失败：error={:?}; runs={:?}; notices={:?}",
                    snapshot.turns[&task].execution.error,
                    snapshot.runs,
                    snapshot.notices,
                );
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let scope = app
            .scope("retain.old-adapter", vec![interface.clone()])
            .await
            .unwrap();
        let old = scope.require(&interface).await.unwrap();
        scope.close().await.unwrap();
        app.retire(id).await.unwrap();
        let scope = app.scope("check.old-adapter", vec![]).await.unwrap();
        assert!(
            scope.call(&old, "describe", vec![]).await.is_err(),
            "旧Adapter句柄必须拒绝调用"
        );
        scope.close().await.unwrap();
        drop(old);
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
    }
}

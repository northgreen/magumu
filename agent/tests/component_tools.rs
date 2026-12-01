use composition_compat::{ComponentValue, Effect, Object, Value as Wire};
use magumu_agent::*;
use std::{cell::Cell, rc::Rc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
#[tokio::test]
async fn existing_lua_service_is_a_tool_without_a_language_specific_tool_binding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let tools = Tools::in_application(application.clone());
            let descriptor = components::tool::contract(&spec());
            let name = application
                .interfaces()
                .declare_contract(descriptor)
                .unwrap();
            let mut loader =
                composition_compat::Loader::new(application.executor(), application.interfaces());
            loader.backend("lua", composition_lua::LuaJit).unwrap();
            let source = format!(
                r#"return function(ctx)
            local service=ctx:object(ctx:describe('{name}'),{{execute=function(args)
                local observer=args[2]
                assert(observer:authorize().case=='ok')
                observer:progress('external-lua-progress')
                return ctx:variant('Result','ok',
                    ctx:record('agent.tool_output/v1',{{
                        value={{source='Lua-service'}},
                        content=setmetatable({{}},{{__composition_list=true}})
                    }}))
            end}})
            ctx:provide('{name}',function() return service end)
        end"#
            );
            application
                .mount(
                    loader
                        .load(composition_compat::Definition {
                            name: "external-lua-tool".into(),
                            backend: "lua".into(),
                            source,
                            inject: vec![],
                            provide: vec![name.clone()],
                        })
                        .unwrap(),
                    composition_core::View::default(),
                )
                .await
                .unwrap();
            let _registration = tools.register_service(spec(), &name).unwrap();
            let current = tools.snapshot().remove(0);
            let (tx, mut rx) = mpsc::channel(8);
            let context = ToolContext {
                subject: magumu_agent::ExecutionSubject::Task(2),
                agent: 1,
                task: 2,
                run: 3,
                workspace: std::env::current_dir().unwrap(),
                cancel: CancellationToken::new(),
                progress: tx,
            };
            assert_eq!(
                tools
                    .execute(&current, context, serde_json::json!({}))
                    .await
                    .unwrap()["source"],
                "Lua-service"
            );
            assert_eq!(rx.recv().await.unwrap(), "external-lua-progress");
            application.shutdown().await.unwrap();
        })
        .await;
}
struct Counter(Rc<Cell<u64>>);
impl Tool for Counter {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let count = self.0.clone();
        Box::pin(async move {
            count.set(count.get() + 1);
            Ok(serde_json::json!({"count":count.get()}))
        })
    }
}
fn spec() -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: "test.count".into(),
        description: "test".into(),
        input: serde_json::json!({"type":"object","additionalProperties":false}),
        output: serde_json::json!({"type":"object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: true,
    }
}
#[tokio::test]
async fn tool_provider_is_real_and_registration_revocation_rejects_old_scopes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let tools = Tools::in_application(application.clone());
            let count = Rc::new(Cell::new(0));
            let registration = tools.register(spec(), Counter(count.clone())).unwrap();
            let current = tools.snapshot().remove(0);
            let (tx, _rx) = mpsc::channel(8);
            let context = ToolContext {
                subject: magumu_agent::ExecutionSubject::Task(2),
                agent: 1,
                task: 2,
                run: 3,
                workspace: std::env::current_dir().unwrap(),
                cancel: CancellationToken::new(),
                progress: tx,
            };
            assert_eq!(
                tools
                    .execute(&current, context.clone(), serde_json::json!({}))
                    .await
                    .unwrap()["count"],
                1
            );
            let interface = components::tool::contract(&current).interface.key();
            let scope = application
                .scope("old-tool-observer", vec![interface.clone()])
                .await
                .unwrap();
            let object = scope.require(&interface).await.unwrap();
            let observer = Object::export(
                &application.executor(),
                scope.context(),
                components::tool::observer_contract(),
                |_, method, _| {
                    Box::pin(async move {
                        Ok(Effect::read(if method == "authorize" {
                            Ok::<(), Error>(()).into_value()?
                        } else {
                            Wire::Null
                        }))
                    })
                },
            )
            .unwrap();
            drop(registration);
            for _ in 0..100 {
                if application
                    .status()
                    .await
                    .unwrap()
                    .fibers
                    .iter()
                    .any(|status| status.name.contains(&interface) && status.retired)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let args = components::tool::Invocation {
                subject: ExecutionSubject::Task(2),
                agent: 1,
                task: 2,
                run: 3,
                workspace: context.workspace.clone().into(),
                arguments: protocol::data(serde_json::json!({})).unwrap(),
            }
            .into_value()
            .unwrap();
            assert!(
                object
                    .invoke(
                        &scope.context(),
                        "execute",
                        vec![args, Wire::Object(observer)]
                    )
                    .await
                    .is_err()
            );
            assert_eq!(count.get(), 1);
            scope.close().await.unwrap();
            let _replacement = tools.register(spec(), Counter(count.clone())).unwrap();
            let next = tools.snapshot().remove(0);
            assert_ne!(current.generation, next.generation);
            assert!(matches!(
                tools
                    .execute(&current, context.clone(), serde_json::json!({}))
                    .await,
                Err(Error::ToolUnavailable(_))
            ));
            assert_eq!(
                tools
                    .execute(&next, context, serde_json::json!({}))
                    .await
                    .unwrap()["count"],
                2
            );
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

use composition_compat::*;
use composition_core::{Runtime, View};
use std::collections::BTreeMap;
#[tokio::test]
async fn lua_callbacks_cannot_borrow_the_callers_private_catalogue() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let interfaces = Interfaces::default();
            let runtime = Runtime::new_local();
            let descriptor = Contract {
                interface: InterfaceId {
                    namespace: "test".into(),
                    name: "restricted".into(),
                    major: 1,
                },
                types: BTreeMap::new(),
                methods: BTreeMap::from([(
                    "probe".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Bool,
                    },
                )]),
            };
            interfaces.declare_contract(descriptor).unwrap();
            interfaces.declare("test.private/v1").unwrap();
            let loader = Loader::new(executor.clone(), interfaces.clone());
            let executor2 = executor.clone();
            let provider = loader
                .native(
                    Definition {
                        name: "private".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec!["test.private/v1".into()],
                    },
                    move |context, _| {
                        let executor = executor2.clone();
                        Box::pin(async move {
                            context
                                .provide(
                                    "test.private/v1",
                                    executor.endpoint(|_, _| {
                                        Box::pin(async {
                                            Ok(Effect::read(Value::String("secret".into())))
                                        })
                                    })?,
                                )
                                .await?;
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            runtime.insert(provider, View::default()).await.unwrap();
            runtime.settle().await.unwrap();
            let mut restricted = Loader::new(
                executor.clone(),
                interfaces
                    .restricted(&["test.restricted/v1".into()])
                    .unwrap(),
            );
            restricted.backend("lua", composition_lua::LuaJit).unwrap();
            let component = restricted
                .load(Definition {
                    name: "restricted".into(),
                    backend: "lua".into(),
                    source: r#"return function(ctx)
        local object=ctx:object(ctx:describe('test.restricted/v1'),{probe=function(args,caller)
            assert(not pcall(function()ctx:call('test.private/v1',nil)end))
            assert(not pcall(function()caller:call('test.private/v1',nil)end))
            return true
        end})
        ctx:provide('test.restricted/v1',function()return object end)
    end"#
                        .into(),
                    inject: vec![],
                    provide: vec!["test.restricted/v1".into()],
                })
                .unwrap();
            runtime.insert(component, View::default()).await.unwrap();
            runtime.settle().await.unwrap();
            let client = loader
                .native(
                    Definition {
                        name: "privileged-caller".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec!["test.private/v1".into(), "test.restricted/v1".into()],
                        provide: vec![],
                    },
                    |context, _| {
                        Box::pin(async move {
                            assert_eq!(
                                context
                                    .call("test.private/v1", Value::Null)
                                    .await?
                                    .string()?,
                                "secret"
                            );
                            let object = context.require_object("test.restricted/v1").await?;
                            assert!(matches!(
                                object.invoke(&context, "probe", vec![]).await?,
                                Value::Bool(true)
                            ));
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            let client = runtime.insert(client, View::default()).await.unwrap();
            let snapshot = runtime.settle().await.unwrap();
            assert_eq!(
                snapshot.get(client).unwrap().state,
                composition_core::FiberState::Active,
                "{:?}",
                snapshot.get(client)
            );
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}

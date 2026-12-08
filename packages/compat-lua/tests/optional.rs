use composition_compat::{
    Contract, Definition, Effect, InterfaceId, Interfaces, Loader,
    LocalExecutor, Method, Object, Requirement, Shape, Value,
};
use composition_core::{FiberState, Runtime, View};
use std::{cell::RefCell, rc::Rc};

#[tokio::test]
async fn embedded_lua_optional_absence_and_provider_changes() {
    tokio::task::LocalSet::new().run_until(exercise()).await;
}
fn definition(
    name: &str,
    inject: Vec<Requirement<String>>,
    provide: &[&str],
) -> Definition {
    Definition {
        name: name.into(),
        backend: "native".into(),
        source: String::new(),
        inject,
        provide: provide.iter().map(|name| (*name).into()).collect(),
    }
}
async fn exercise() {
    let interfaces = Interfaces::default();
    for name in [
        "optional.sink/v1",
        "optional.dependency/v1",
        "optional.probe/v1",
    ] {
        interfaces.declare(name).unwrap();
    }
    let executor = LocalExecutor::new();
    interfaces.declare_contract(dependency_contract()).unwrap();
    let mut loader = Loader::new(executor.clone(), interfaces);
    loader.backend("lua", composition_lua::LuaJit).unwrap();
    let runtime = Runtime::new_local();
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    let ex = executor.clone();
    let sink = loader
        .native(
            definition("sink", vec![], &["optional.sink/v1"]),
            move |context, _| {
                let (log, ex) = (log.clone(), ex.clone());
                Box::pin(async move {
                    context
                        .provide(
                            "optional.sink/v1",
                            ex.endpoint(move |_, value| {
                                let log = log.clone();
                                Box::pin(async move {
                                    log.borrow_mut()
                                        .push(value.string()?.to_owned());
                                    Ok(Effect::read(Value::Null))
                                })
                            })?,
                        )
                        .await?;
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    runtime.insert(sink, View::default()).await.unwrap();
    let mut guest = definition(
        "guest",
        vec![
            Requirement::optional("optional.dependency/v1".into()),
            Requirement::required("optional.sink/v1".into()),
        ],
        &["optional.probe/v1"],
    );
    guest.backend = "lua".into();
    guest.source = r#"return function(ctx)
        assert(not pcall(function() ctx:optional('unknown/v1') end))
        assert(not pcall(function() ctx:optional('optional.probe/v1') end))
        local dependency=ctx:optional('optional.dependency/v1')
        local label=dependency and dependency:call(nil) or 'absent'
        ctx:call('optional.sink/v1','start:'..label)
        ctx:provide('optional.probe/v1',function() return label end)
        return function(cleanup)
            cleanup:call('optional.sink/v1','stop:'..label)
        end
    end"#
        .into();
    let guest = runtime
        .insert(loader.load(guest).unwrap(), View::default())
        .await
        .unwrap();
    assert_eq!(
        runtime.settle().await.unwrap().get(guest).unwrap().state,
        FiberState::Active
    );
    assert_eq!(&*events.borrow(), &["start:absent"]);
    let ex = executor.clone();
    let dependency = loader
        .native(
            definition("dependency", vec![], &["optional.dependency/v1"]),
            move |context, _| {
                let ex = ex.clone();
                Box::pin(async move {
                    let object = Object::export(
                        &ex,
                        context.clone(),
                        dependency_contract(),
                        |_, _, _| {
                            Box::pin(async {
                                Ok(Effect::read(Value::String(
                                    "present".into(),
                                )))
                            })
                        },
                    )?;
                    context.provide_object(&ex, object).await?;
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    let dependency = runtime.insert(dependency, View::default()).await.unwrap();
    assert_eq!(
        runtime.settle().await.unwrap().get(guest).unwrap().state,
        FiberState::Active
    );
    runtime.retire(dependency).await.unwrap();
    assert_eq!(
        runtime.settle().await.unwrap().get(guest).unwrap().state,
        FiberState::Active
    );
    runtime.retire(guest).await.unwrap();
    runtime.settle().await.unwrap();
    assert_eq!(
        &*events.borrow(),
        &[
            "start:absent",
            "stop:absent",
            "start:present",
            "stop:present",
            "start:absent",
            "stop:absent",
        ]
    );
    runtime.shutdown().await.unwrap();
    drop(loader);
    executor.close().await.unwrap();
    assert_eq!(executor.live_endpoints(), 0);
}

fn dependency_contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "optional".into(),
            name: "dependency".into(),
            major: 1,
        },
        types: Default::default(),
        methods: std::collections::BTreeMap::from([(
            "call".into(),
            Method {
                arguments: vec![Shape::Dynamic],
                output: Shape::Dynamic,
            },
        )]),
    }
}

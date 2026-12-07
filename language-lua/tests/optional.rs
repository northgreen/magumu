//! 独立语言库的可选依赖观察与代次切换。
use composition_compat::{
    Contract, Definition, Effect, InterfaceId, Method, Object, Requirement,
    Shape, Value, language,
};
use composition_core::View;
use composition_host::Application;
use std::{cell::RefCell, rc::Rc};
#[path = "../../test-support/language.rs"]
mod runtime;

#[tokio::test]
async fn portable_lua_optional_absence_and_provider_changes() {
    tokio::task::LocalSet::new().run_until(exercise()).await;
}
async fn exercise() {
    let app = Application::new();
    runtime::install(&app).await;
    let interfaces = app.interfaces();
    for name in [
        "optional.sink/v1",
        "optional.dependency/v1",
        "optional.probe/v1",
    ] {
        interfaces.declare_contract(unary(name)).unwrap();
    }
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    app.provide(
        interfaces.describe("optional.sink/v1").unwrap(),
        move |owner, executor| {
            let log = log.clone();
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    unary("optional.sink/v1"),
                    move |_, _, mut args| {
                        let log = log.clone();
                        Box::pin(async move {
                            log.borrow_mut()
                                .push(args.remove(0).string()?.to_owned());
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
            })
        },
    )
    .await
    .unwrap();
    let compiled = app
        .prepare_language(
            "lua",
            2,
            language::Prepare {
                name: "optional".into(),
                source: r#"return function(ctx)
            assert(not pcall(function() ctx:optional('unknown/v1') end))
            assert(not pcall(function() ctx:optional('optional.probe/v1') end))
            local dependency=ctx:optional('optional.dependency/v1')
            local label=dependency and dependency:call(nil) or 'absent'
            ctx:require('optional.sink/v1'):call('start:'..label)
            ctx:provide('optional.probe/v1',function() return label end)
            return function(cleanup)
                cleanup:require('optional.sink/v1'):call('stop:'..label)
            end
        end"#
                    .into(),
                options: composition_compat::Data::Map(Default::default()),
                limits: language::Limits::tool(),
            },
        )
        .await
        .unwrap();
    let component = compiled
        .component(
            &app,
            Definition {
                name: "optional-script".into(),
                backend: "lua".into(),
                source: String::new(),
                inject: vec![
                    Requirement::optional("optional.dependency/v1".into()),
                    Requirement::required("optional.sink/v1".into()),
                ],
                provide: vec!["optional.probe/v1".into()],
            },
            interfaces,
        )
        .unwrap();
    let guest = app.mount(component, View::default()).await.unwrap();
    assert_eq!(probe(&app).await, "absent");
    let provider = app
        .provide(unary("optional.dependency/v1"), |owner, executor| {
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    unary("optional.dependency/v1"),
                    |_, _, _| {
                        Box::pin(async {
                            Ok(Effect::read(Value::String("present".into())))
                        })
                    },
                )
            })
        })
        .await
        .unwrap();
    assert_eq!(probe(&app).await, "present");
    app.retire(provider.component).await.unwrap();
    assert_eq!(probe(&app).await, "absent");
    app.retire(guest).await.unwrap();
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
    drop(compiled);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
fn unary(name: &str) -> Contract {
    let (name, version) = name.rsplit_once("/v").unwrap();
    let (namespace, name) = name.rsplit_once('.').unwrap();
    Contract {
        interface: InterfaceId {
            namespace: namespace.into(),
            name: name.into(),
            major: version.parse().unwrap(),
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
async fn probe(app: &Application) -> String {
    let scope = app
        .scope_root("probe", vec!["optional.probe/v1".into()])
        .await
        .unwrap();
    let value = scope
        .context()
        .call("optional.probe/v1", Value::Null)
        .await
        .unwrap();
    scope.close().await.unwrap();
    value.string().unwrap().into()
}

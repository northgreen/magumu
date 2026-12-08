//! 固定通用宿主后晚编译未知可选依赖组件。
use composition_compat::{
    Contract, Effect, ExportObject, InterfaceId, Method, Object, Shape, Value,
    ValueMap, portable::factory::ComponentModule,
};
use composition_host::Application;
use composition_native::NativeLibrary;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
#[path = "dynamic/fixture.rs"]
mod fixture;

#[test]
fn fixed_host_optional_slots_survive_provider_transitions() {
    let mut fixture = fixture::Fixture::new();
    assert!(fixture.directory().is_dir());
    let (path, _) = fixture
        .build("optional", include_str!("fixtures/optional_component.rs"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(exercise(&path)));
}
fn contract(
    name: &str,
    method: &str,
    arguments: Vec<Shape>,
    output: Shape,
) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "late".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            method.into(),
            Method { arguments, output },
        )]),
    }
}
async fn label(app: &Application) -> String {
    let scope = app
        .scope_root("observe", vec!["late.optional/v1".into()])
        .await
        .unwrap();
    let object = scope.require("late.optional/v1").await.unwrap();
    let value = scope.call(&object, "label", vec![]).await.unwrap();
    scope.close().await.unwrap();
    value.string().unwrap().into()
}
async fn exercise(path: &std::path::Path) {
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    app.provide(
        contract("events", "record", vec![Shape::String], Shape::Null),
        move |owner, executor| {
            let log = log.clone();
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    contract(
                        "events",
                        "record",
                        vec![Shape::String],
                        Shape::Null,
                    ),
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
    let code = library.clone();
    app.provide(code.contract().clone(), move |owner, executor| {
        let code = code.clone();
        Box::pin(async move { code.object(&executor, owner) })
    })
    .await
    .unwrap();
    let name = ComponentModule::interface_id().key();
    let scope = app.scope_root("prepare", vec![name.clone()]).await.unwrap();
    let prepared = app
        .prepare_component_module(
            scope.require(&name).await.unwrap(),
            scope.context(),
            Value::Record {
                type_name: "late.optional.inputs/v1".into(),
                fields: ValueMap::new(),
            },
        )
        .await
        .unwrap();
    scope.close().await.unwrap();
    let installed = app.install_prepared(prepared).await.unwrap();
    assert_eq!(label(&app).await, "absent");
    let dependency = app
        .provide(
            contract("dependency", "label", vec![], Shape::String),
            |owner, executor| {
                Box::pin(async move {
                    Object::export(
                        &executor,
                        owner,
                        contract("dependency", "label", vec![], Shape::String),
                        |_, _, _| {
                            Box::pin(async {
                                Ok(Effect::read(Value::String(
                                    "present".into(),
                                )))
                            })
                        },
                    )
                })
            },
        )
        .await
        .unwrap();
    assert_eq!(label(&app).await, "present");
    app.retire(dependency.component).await.unwrap();
    assert_eq!(label(&app).await, "absent");
    installed.retire().await.unwrap();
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
    drop(installed);
    app.shutdown().await.unwrap();
    drop(app);
    assert_eq!(library.live_instances(), 0);
    assert!(library.try_close().is_ok());
}

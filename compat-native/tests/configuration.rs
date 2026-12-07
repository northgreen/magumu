//! 相同ConfigRef字段通过本地与真实ABI的明确依赖能力槽装配。
use composition_compat::{
    ComponentValue, ExportObject, InterfaceId,
    portable::factory::ComponentModule,
};
use composition_config::Definition;
use composition_host::{
    Application, ComponentAssembly,
    configuration::{
        self, CONTROL, ConfigurationBinder, ConfigurationControlClient,
        export_binder_slot,
    },
};
use composition_native::NativeLibrary;
#[path = "../../config/tests/fixtures/configured.rs"]
mod component;
#[path = "dynamic/fixture.rs"]
mod fixture;
use component::*;

#[test]
fn configuration_fields_run_builtin_and_late_compiled_native() {
    let mut fixture = fixture::Fixture::new();
    assert!(fixture.directory().is_dir());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let dependencies = format!(
        "composition_config={{path={:?}}}\nserde={{version=\"1\",features=[\"derive\"]}}\n",
        root.join("config"),
    );
    let source = format!(
        "{}\n{}",
        include_str!("../../config/tests/fixtures/configured.rs")
            .replace("//!", "//"),
        "fn module() -> composition_native::sdk::Module {\n\
         composition_native::sdk::Module::from_component::<Configured>()\n\
         }\ncomposition_native::export_module!(module);",
    );
    let (path, _) = fixture.build_with_dependencies(
        "configuration",
        &source,
        &dependencies,
    );
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            for external in [false, true] {
                tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    exercise(&library, external),
                )
                .await
                .expect("configuration ABI exercise timed out");
            }
        }));
}
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "configured".into(),
        name: name.into(),
        major: 1,
    }
}
async fn exercise(library: &NativeLibrary, external: bool) {
    let app = Application::new();
    app.start().await.unwrap();
    configuration::install(&app).await.unwrap();
    let publisher = app
        .scope_root("publisher", vec![CONTROL.into()])
        .await
        .unwrap();
    let control = ConfigurationControlClient::new(
        publisher.require(CONTROL).await.unwrap(),
        publisher.context(),
    )
    .unwrap();
    for (name, label) in [("left", "one"), ("right", "two")] {
        control
            .register(
                Definition::typed::<Settings>(name).unwrap(),
                composition_compat::Data::from_json(
                    serde_json::json!({"label":label}),
                )
                .unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        let binder = control.binder(name.into()).await.unwrap().unwrap();
        let id = identity(&format!("{name}_binding"));
        app.provide(
            ConfigurationBinder::contract_at(id.clone()),
            move |owner, executor| {
                Box::pin(std::future::ready(export_binder_slot(
                    binder.clone(),
                    id.clone(),
                    owner,
                    executor,
                )))
            },
        )
        .await
        .unwrap();
    }
    if external {
        let library = library.clone();
        app.provide(library.contract().clone(), move |owner, executor| {
            let library = library.clone();
            Box::pin(async move { library.object(&executor, owner) })
        })
        .await
        .unwrap();
    }
    for name in ["left", "right"] {
        let inputs = ConfiguredInputs {
            instance: name.into(),
            slot: format!("{name}_binding"),
        };
        let prepared = if external {
            let temporary = app
                .scope_root(
                    "prepare-module",
                    vec![ComponentModule::interface_id().key()],
                )
                .await
                .unwrap();
            let prepared = app
                .prepare_component_module(
                    temporary
                        .require(&ComponentModule::interface_id().key())
                        .await
                        .unwrap(),
                    temporary.context(),
                    inputs.into_value().unwrap(),
                )
                .await
                .unwrap();
            temporary.close().await.unwrap();
            prepared
        } else {
            Configured::prepare(inputs).unwrap()
        };
        assert_eq!(prepared.dependencies().len(), 1);
        assert_eq!(
            prepared.dependencies()[0].target.interface,
            identity(&format!("{name}_binding"))
        );
        app.install_prepared(prepared).await.unwrap();
    }
    let reader = app
        .scope_root(
            "reader",
            vec![identity("left").key(), identity("right").key()],
        )
        .await
        .unwrap();
    for (name, label) in [("left", "one"), ("right", "two")] {
        let id = identity(name);
        let client = ConfiguredClient::new_at(
            reader.require(&id.key()).await.unwrap(),
            reader.context(),
            id,
        )
        .unwrap();
        assert!(client.requires_context().await.unwrap());
        assert_eq!(
            client.label().await.unwrap(),
            format!("{name}:{name}_binding:{label}")
        );
    }
    reader.close().await.unwrap();
    publisher.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

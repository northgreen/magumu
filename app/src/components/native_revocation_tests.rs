//! native assembly专用目录接线必须即时撤销已签发的嵌套能力。
use super::*;
use composition_compat::{Error as CompatError, portable::CallContext};
use composition_dual_components::{Greeter, GreeterInputs};

#[path = "../../tests/fixtures/native_revocation.rs"]
mod business;

#[test]
fn native_assembly_trust_revokes_old_nested_capabilities_in_same_caller() {
    let mut fixture = fixture::Fixture::new();
    let source = format!(
        "{}\nfn module() -> composition_native::sdk::Module {{\n\
         composition_native::sdk::Module::from_component::<Authority>() }}\n\
         composition_native::export_module!(module);",
        include_str!("../../tests/fixtures/native_revocation.rs"),
    );
    let (library, _) = fixture.build("revocation", &source);
    let scenario = exercise(library, fixture.directory());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(scenario));
}

async fn exercise(library: PathBuf, directory: &Path) {
    let app = Application::new();
    app.start().await.unwrap();
    let manager = Manager::install(app.clone(), Tools::default())
        .await
        .unwrap();
    manager
        .set_trust_file(directory.join("trust.json"))
        .unwrap();
    let marker = directory.join("initializations.log");
    let input = marker.display().to_string();
    let prepared = business::Authority::prepare_portable(input).unwrap();
    let config = ComponentConfig {
        name: "native-authority".into(),
        backend: ComponentBackend::Native,
        backend_version: 1,
        backend_options: serde_json::json!({}),
        limits: Default::default(),
        path: library,
        target: ComponentTarget::Assembly {
            definition: Box::new(prepared.definition().clone()),
            inputs: prepared.inputs().clone(),
            ui: false,
        },
        requires: vec![],
        entry: None,
    };
    let manifest = directory.join("authority.json");
    std::fs::write(&manifest, serde_json::to_vec(&config).unwrap()).unwrap();
    manager.approve_full_product(&manifest).await.unwrap();
    assert!(!manager.is_loaded("native-authority"));
    manager.load_file(&manifest).await.unwrap();
    let neighbor = app
        .install::<Greeter>(GreeterInputs {
            prefix: "neighbor:".into(),
        })
        .await
        .unwrap();
    let scope = app
        .scope_root(
            "same-open-caller",
            vec![
                business::Authority::interface_id().key(),
                Greeter::interface_id().key(),
            ],
        )
        .await
        .unwrap();
    let service = business::AuthorityClient::new(
        scope
            .require(&business::Authority::interface_id().key())
            .await
            .unwrap(),
        scope.context(),
    )
    .unwrap();
    let adjacent = composition_dual_components::GreeterClient::new(
        scope.require(&Greeter::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let context = CallContext::caller(scope.context());
    let object = service.object().await.unwrap();
    let callback = service.callback().await.unwrap();
    let nested = service.nested().await.unwrap();
    assert_eq!(service.ping().await.unwrap(), "authority-live");
    assert!(matches!(
        object.object.invoke(&context, "ping", vec![]).await.unwrap(),
        Wire::String(text) if text == "leaf-live"
    ));
    assert!(matches!(
        nested.objects[0].object.invoke(&context, "ping", vec![])
            .await.unwrap(),
        Wire::String(text) if text == "leaf-live"
    ));
    assert_eq!(
        callback
            .call::<_, String>(&context, "direct".to_string())
            .await
            .unwrap(),
        "direct"
    );
    assert_eq!(
        nested
            .callback
            .call::<_, String>(&context, "nested".to_string())
            .await
            .unwrap(),
        "nested"
    );
    let before = manager.list().await.unwrap();
    let binding = app
        .provider(&business::Authority::interface_id().key())
        .await
        .unwrap();

    // 不关闭caller、不卸载状态：所有旧能力必须给出同一明确错误类型。
    manager
        .revoke_full_product("native-authority")
        .await
        .unwrap();
    assert!(matches!(
        service.ping().await,
        Err(CompatError::CapabilityRevoked)
    ));
    assert!(matches!(
        object.object.invoke(&context, "ping", vec![]).await,
        Err(CompatError::CapabilityRevoked)
    ));
    assert!(matches!(
        nested.objects[0]
            .object
            .invoke(&context, "ping", vec![])
            .await,
        Err(CompatError::CapabilityRevoked)
    ));
    assert!(matches!(
        callback
            .call::<_, String>(&context, "old".to_string())
            .await,
        Err(CompatError::CapabilityRevoked)
    ));
    assert!(matches!(
        nested
            .callback
            .call::<_, String>(&context, "old-nested".to_string())
            .await,
        Err(CompatError::CapabilityRevoked)
    ));
    assert_eq!(manager.list().await.unwrap(), before);
    assert_eq!(
        app.provider(&business::Authority::interface_id().key())
            .await
            .unwrap(),
        binding
    );
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "initialize\n");
    assert_eq!(
        adjacent.echo("still-live".into(), 17).await.unwrap(),
        ("neighbor:still-live".into(), 17)
    );

    drop((service, adjacent, object, callback, nested, context));
    scope.close().await.unwrap();
    manager.unload("native-authority").await.unwrap();
    neighbor.retire().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

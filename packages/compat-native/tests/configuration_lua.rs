//! Lua直接调用同一Binder/Reader契约，不复制配置协议或获取control。
use composition_compat::{Backend, ExportObject};
use composition_config::Definition;
use composition_host::{
    Application, PreparedAssembly,
    configuration::{
        self, CONTROL, ConfigurationBinder, ConfigurationControlClient,
        export_binder_slot,
    },
};
use serde_json::json;

#[tokio::test]
async fn lua_calls_the_shared_reader_protocol_and_releases_its_endpoints() {
    tokio::task::LocalSet::new().run_until(exercise()).await;
}
async fn exercise() {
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
    let schema = Definition::new(
        "lua",
        json!({
            "description":"Lua单段配置", "type":"object",
            "properties": {"label":{"description":"显示标签", "type":"string"}},
            "required":["label"], "additionalProperties":false
        }),
    )
    .unwrap();
    control
        .register(
            schema,
            composition_compat::Data::from_json(json!({"label":"lua-value"}))
                .unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    let binder = control.binder("lua".into()).await.unwrap().unwrap();
    app.provide(ConfigurationBinder::contract(), move |owner, executor| {
        Box::pin(std::future::ready(export_binder_slot(
            binder.clone(),
            ConfigurationBinder::interface_id(),
            owner,
            executor,
        )))
    })
    .await
    .unwrap();
    let definition = composition_compat::Definition {
        name: "lua-config-consumer".into(),
        backend: "lua".into(),
        inject: vec![ConfigurationBinder::interface_id().key().into()],
        provide: vec![],
        source: r#"return function(ctx)
            local binder = ctx:require('configuration.binder/v1')
            local reader = binder:activate()
            local snapshot = reader:read()
            assert(snapshot.definition == 'lua')
            assert(snapshot.value.label == 'lua-value')
            assert(tonumber(tostring(snapshot.revision)) > 0)
            assert(#snapshot.fingerprint > 0)
            assert(not pcall(function()
                ctx:require('configuration.control/v1')
            end))
        end"#
            .into(),
    };
    let endpoint = composition_lua::LuaJit
        .load(&app.executor(), &definition)
        .unwrap();
    let prepared = PreparedAssembly::native(
        definition,
        &app.interfaces(),
        move |owner, _| {
            let endpoint = endpoint.clone();
            Box::pin(async move {
                let value = owner
                    .invoke(endpoint, composition_compat::Value::Null)
                    .await?;
                Ok(composition_compat::Effect::read(value))
            })
        },
    )
    .unwrap();
    let installed = app.install_prepared(prepared).await.unwrap();
    installed.retire().await.unwrap();
    publisher.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

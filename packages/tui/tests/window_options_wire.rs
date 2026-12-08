//! Lua使用公开v3能力读写视觉选项，并验证旧v2名称不能取得新契约
mod support;
use composition_compat::{Definition, Loader};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{Bindings, components::DesktopSession};
use std::{collections::BTreeMap, rc::Rc};

#[tokio::test]
async fn lua_round_trips_window_options_through_v3_only() {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

async fn scenario() {
    let app = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let mut loader = Loader::new(app.executor(), app.interfaces());
    loader.backend("lua", composition_lua::LuaJit).unwrap();
    let source = r#"return function(ctx)
        local p=protocol(ctx)
        local api=ctx:require('ui.desktop/v3')
        local buffer=api:attach('window.options.test','OPTIONS')
        local window=buffer:window(true)
        local current=p.call(window,'ui.window/v3','options',{})
        assert(current.border and current.title and not current.separator)
        assert(current.backdrop.case=='Dim')
        p.call(window,'ui.window/v3','set_options',{{
            border=false,title=false,separator=true,backdrop='None'
        }})
        local changed=p.call(window,'ui.window/v3','options',{})
        assert(not changed.border and not changed.title and changed.separator)
        assert(changed.backdrop.case=='None')
        local ok=pcall(function()
            p.call(window,'ui.window/v3','set_options',{{
                border=true,title=true,separator=false,backdrop='Unknown'
            }})
        end)
        assert(not ok)
    end"#;
    let fiber = app
        .mount(
            loader
                .load(Definition {
                    name: "window-options-lua".into(),
                    backend: "lua".into(),
                    source: support::lua(source),
                    inject: vec!["ui.desktop/v3".into()],
                    provide: vec![],
                })
                .unwrap(),
            composition_core::View::default(),
        )
        .await
        .unwrap();
    let error = app
        .scope_root("old-ui-version", vec!["ui.desktop/v2".into()])
        .await
        .err()
        .expect("旧v2身份必须被拒绝");
    assert!(
        matches!(error, composition_compat::Error::UnknownInterface(name)
        if name == "ui.desktop/v2")
    );
    app.retire(fiber).await.unwrap();
    assert!(client.snapshot().await.unwrap().runs.is_empty());
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}

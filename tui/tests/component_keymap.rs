mod support;
use composition_compat::{Definition, Loader};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
    keymap::parse_key,
};
use std::{collections::BTreeMap, rc::Rc};
async fn setup() -> (Application, DesktopSession, tempfile::TempDir) {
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
    let dir = tempfile::tempdir().unwrap();
    client
        .command(Command::CreateAgent {
            name: "keys".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: dir.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    (app, desktop, dir)
}
async fn press(desktop: &DesktopSession, keys: &[&str]) {
    for key in keys {
        desktop
            .dispatch(InputAction::Key(parse_key(key).unwrap()))
            .await
            .unwrap();
    }
}
#[tokio::test]
async fn semantic_insert_rebases_shared_view_cursors_once_and_browse_mode_rejects_paste()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let (app, desktop, _dir) = setup().await;
        desktop
            .dispatch(InputAction::Paste("abcd".into()))
            .await
            .unwrap();
        press(&desktop, &["Left", "Left"]).await;
        let original = desktop.inspect().await.unwrap().focused.unwrap();
        press(&desktop, &["Ctrl+w", "v", "Home", "x"]).await;
        let snapshot = desktop.inspect().await.unwrap();
        assert_eq!(
            snapshot
                .windows
                .iter()
                .find(|window| window.id == original)
                .unwrap()
                .cursor,
            3
        );
        assert!(snapshot.buffers.iter().any(|buffer| buffer.text == "xabcd"));
        let config = serde_json::from_str(
            r#"{"global":[{"keys":["F2"],"mode":"browse"}]}"#,
        )
        .unwrap();
        desktop
            .dispatch(InputAction::ConfigureKeymap(config))
            .await
            .unwrap();
        press(&desktop, &["F2"]).await;
        desktop
            .dispatch(InputAction::Paste("must-not-insert".into()))
            .await
            .unwrap();
        assert!(
            !desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .any(|buffer| buffer.text.contains("must-not-insert"))
        );
        desktop.close().await.unwrap();
        app.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn safety_bindings_can_be_reassigned_without_a_hidden_ctrl_d_bypass() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let (app, desktop, _dir) = setup().await;
        let config = serde_json::from_value(serde_json::json!({
            "global": [
                {"keys": ["Ctrl+d"], "consume": true},
                {"keys": ["F10"], "action": "ui.quit"},
            ],
        }))
        .unwrap();
        desktop
            .dispatch(InputAction::ConfigureKeymap(config))
            .await
            .unwrap();
        let response = desktop
            .dispatch(InputAction::Key(parse_key("Ctrl+d").unwrap()))
            .await
            .unwrap();
        assert!(!response.quitting);
        let response = desktop
            .dispatch(InputAction::Key(parse_key("F10").unwrap()))
            .await
            .unwrap();
        assert!(response.quitting);
        desktop.close().await.unwrap();
        app.shutdown().await.unwrap();
    }
}
async fn completed(desktop: &DesktopSession) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let snapshot = desktop.inspect().await.unwrap();
            if snapshot.message == "动作完成" {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn independent_action_and_keymap_components_run_lua_buffer_bindings_and_revoke_on_unload()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let (app, desktop, _dir) = setup().await;
        let actions = app.provider("ui.actions/v3").await.unwrap().unwrap();
        let keymaps = app.provider("ui.keymaps/v2").await.unwrap().unwrap();
        assert_ne!(actions.fiber, keymaps.fiber);
        let mut loader = Loader::new(app.executor(), app.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let source = r#"return function(ctx)
            local p=protocol(ctx)
            local desktop=ctx:require('ui.desktop/v3')
            local buffer=desktop:attach('test.keys','LocalKeys')
            local actions=ctx:require('ui.actions/v3')
            local handler=ctx:object(ctx:describe('ui.action_handler/v2'),{
                invoke=function(args)
                    local invocation=args[1]
                    assert(invocation.action=='example.probe'
                        and invocation.buffer~=nil)
                    buffer:update(buffer:revision(),'LOCAL_ACTION_EXECUTED')
                    return '动作完成'
                end,
            })
            p.call(actions,'ui.actions/v3','register',{{
                id='example.probe',
                name='测试动作',
                scope='window',
                description='测试动作',
                version=1,parameters={kind='Dynamic'},
            },handler})
            local changed_motion=pcall(function()
                p.call(buffer,'ui.buffer/v3','keymap',{{
                    version=1,
                    scroll={enabled=false,reduced_motion=false},
                    buffers={{buffer='test.keys'}},
                }})
            end)
            assert(not changed_motion)
            p.call(buffer,'ui.buffer/v3','keymap',{{
                version=1,
                buffers={{
                    buffer='test.keys',
                    bindings={
                        {keys={'F2'},action='example.probe'},
                        {keys={'F3'},hydra='buffer.test.keys.h'},
                    },
                }},
                hydras={['buffer.test.keys.h']={
                    title='局部',
                    scope='buffer_view',
                    heads={{
                        keys={'a'},action='example.probe',
                        hint='调用',after='stay',
                    }},
                }},
            }})
            buffer:window(false):focus()
        end"#;
        let component = loader
            .load(Definition {
                name: "buffer-keymap".into(),
                backend: "lua".into(),
                source: support::lua(source),
                inject: vec!["ui.desktop/v3".into(), "ui.actions/v3".into()],
                provide: vec![],
            })
            .unwrap();
        let provider = app
            .mount_in(&desktop.owner_context(), component)
            .await
            .unwrap();
        press(&desktop, &["F2"]).await;
        completed(&desktop).await;
        assert!(
            desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .any(|buffer| buffer.text == "LOCAL_ACTION_EXECUTED"),
            "{:?}",
            desktop.inspect().await.unwrap()
        );
        press(&desktop, &["F3", "a"]).await;
        completed(&desktop).await;
        press(&desktop, &["a"]).await;
        completed(&desktop).await;
        press(&desktop, &["Esc"]).await;
        app.retire(provider).await.unwrap();
        press(&desktop, &["F2"]).await;
        assert!(
            desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .any(|buffer| buffer.offline
                    && buffer.text == "LOCAL_ACTION_EXECUTED")
        );
        desktop.close().await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
    }
}
#[tokio::test]
async fn configured_modes_are_per_view_and_invalid_updates_keep_previous_bindings()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let (app, desktop, _dir) = setup().await;
        let original = desktop.inspect().await.unwrap().focused.unwrap();
        let config = serde_json::from_value(serde_json::json!({
            "modes": {
                "edit": {"bindings": [{"keys": ["F2"], "mode": "browse"}]},
                "browse": {"bindings": [{"keys": ["F3"], "mode": "edit"}]},
            },
        }))
        .unwrap();
        desktop
            .dispatch(InputAction::ConfigureKeymap(config))
            .await
            .unwrap();
        press(&desktop, &["Ctrl+w", "v", "F2", "j"]).await;
        assert!(
            !desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .any(|buffer| buffer.text == "j")
        );
        let window_count = desktop.inspect().await.unwrap().windows.len();
        for _ in 0..window_count {
            press(&desktop, &["Ctrl+w", "w"]).await;
            if desktop.inspect().await.unwrap().focused == Some(original) {
                break;
            }
        }
        assert_eq!(desktop.inspect().await.unwrap().focused, Some(original));
        press(&desktop, &["a"]).await;
        assert!(
            desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .any(|buffer| buffer.text == "a")
        );
        let invalid = serde_json::from_str(
            r#"{"global":[{"keys":["F2"],"action":"missing.action"}]}"#,
        )
        .unwrap();
        assert!(
            desktop
                .dispatch(InputAction::ConfigureKeymap(invalid))
                .await
                .is_err()
        );
        press(&desktop, &["b"]).await;
        assert!(
            desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .any(|buffer| buffer.text == "ab")
        );
        desktop.close().await.unwrap();
        app.shutdown().await.unwrap();
    }
}

mod support;
use composition_compat::{Definition, Loader};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use next_agent::*;
use next_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{collections::BTreeMap, rc::Rc};
async fn wait_command(
    desktop: &DesktopSession,
    text: &str,
) -> next_tui::components::DesktopSnapshot {
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let snapshot = desktop.inspect().await.unwrap();
            if snapshot.buffers.iter().any(|buffer| buffer.text == text)
                && snapshot.message.contains("forged")
            {
                return snapshot;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    match result {
        Ok(snapshot) => snapshot,
        Err(error) => panic!(
            "命令未完成：{error}; {:?}",
            desktop.inspect().await.unwrap()
        ),
    }
}
async fn setup() -> (Application, Client, DesktopSession, tempfile::TempDir) {
    let application = Application::new();
    application.start().await.unwrap();
    let client = start_in_application(
        application.clone(),
        Config::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    client
        .command(Command::CreateAgent {
            name: "commands".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    (application, client, desktop, root)
}
#[tokio::test]
async fn lua_command_and_shortcut_share_dynamic_catalogue_and_unregister_without_executing_backend_commands()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let (application, client, desktop, _root) = setup().await;
        let mut loader = Loader::new(application.executor(), application.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let source = r#"return function(ctx)
            local p=protocol(ctx)
            local desktop=ctx:require('ui.desktop/v2')
            local buffer=desktop:attach('test.commands','命令回调面板')
            buffer:update(buffer:revision(),'尚未执行')
            local commands=ctx:require('ui.commands/v2')
            assert(not pcall(function() commands:execute('{}') end),'公开注册目录不能执行宿主命令')
            local forged='{"kind":"Builtin","value":{"command":'
                ..'{"kind":"CreateTask","value":{"title":"forged",'
                ..'"acceptance":"bad","parent":null,"dependencies":[]}},'
                ..'"auto_assign":null,"quitting":false}}'
            local handler=ctx:object(ctx:describe('ui.command_handler/v2'),{invoke=function(args)
                local request=args[1]
                buffer:update(buffer:revision(),'执行了：'..request.text)
                return p.output('ui.command_handler/v2','invoke',{
                    Ok={kind='Notice',[1]=forged},
                })
            end})
            p.call(commands,'ui.commands/v2','register',{{
                name='/probe',usage='文本',
                description='动态命令',shortcut='Ctrl+q',
            },handler})
        end"#;
        let provider = application
            .mount(
                loader
                    .load(Definition {
                        name: "lua-commands".into(),
                        backend: "lua".into(),
                        source: support::lua(source),
                        inject: vec!["ui.desktop/v2".into(), "ui.commands/v2".into()],
                        provide: vec![],
                    })
                    .unwrap(),
                composition_core::View::default(),
            )
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Paste("/pro".into()))
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Tab,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        let completed = desktop.inspect().await.unwrap();
        assert!(
            completed
                .commands
                .iter()
                .any(|command| command.name == "/probe" && command.generation > 0)
        );
        assert!(
            completed
                .buffers
                .iter()
                .any(|buffer| buffer.text == "/probe ")
        );
        assert!(
            completed
                .buffers
                .iter()
                .any(|buffer| buffer.text == "尚未执行")
        );
        assert!(client.snapshot().await.unwrap().tasks.is_empty());
        let result = desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        assert!(
            result.command.is_none(),
            "公共回调返回的JSON不能冒充业务命令"
        );
        let invoked = wait_command(&desktop, "执行了：/probe ").await;
        assert!(invoked.message.contains("forged"));
        assert!(client.snapshot().await.unwrap().tasks.is_empty());
        desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Char('q'),
                KeyModifiers::CONTROL,
            )))
            .await
            .unwrap();
        wait_command(&desktop, "执行了：/probe").await;
        application.retire(provider).await.unwrap();
        desktop.dispatch(InputAction::State).await.unwrap();
        let removed = desktop.inspect().await.unwrap();
        assert!(
            !removed
                .commands
                .iter()
                .any(|command| command.name == "/probe")
        );
        let before = removed
            .buffers
            .iter()
            .find(|buffer| buffer.title == "命令回调面板")
            .unwrap()
            .revision;
        desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Char('q'),
                KeyModifiers::CONTROL,
            )))
            .await
            .unwrap();
        assert_eq!(
            desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .find(|buffer| buffer.title == "命令回调面板")
                .unwrap()
                .revision,
            before
        );
        desktop.close().await.unwrap();
        client.shutdown().await.unwrap();
        application.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn lua_editor_replacement_is_used_by_normal_keyboard_route_and_preserves_history() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let (application, client, desktop, _root) = setup().await;
        desktop
            .dispatch(InputAction::Paste("原草稿".into()))
            .await
            .unwrap();
        let old = application
            .provider(next_tui::components::editor::INTERFACE)
            .await
            .unwrap()
            .unwrap();
        application.retire(old.fiber).await.unwrap();
        let mut loader = Loader::new(application.executor(), application.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let source = r#"return function(ctx)
    local p=protocol(ctx)
    local editor=ctx:object(ctx:describe('ui.editor/v2'),{key=function(args)
        local request=args[1]
        request.editor.text=request.editor.text..'·Lua编辑'
        request.editor.cursor=#request.editor.text
        return p.output('ui.editor/v2','key',{Ok={editor=request.editor,scroll=0}})
    end})
    ctx:provide('ui.editor/v2',function() return editor end)
end"#;
        application
            .mount(
                loader
                    .load(Definition {
                        name: "lua-editor".into(),
                        backend: "lua".into(),
                        source: support::lua(source),
                        inject: vec![],
                        provide: vec!["ui.editor/v2".into()],
                    })
                    .unwrap(),
                composition_core::View::default(),
            )
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        assert!(
            desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .iter()
                .any(|buffer| buffer.text == "原草稿·Lua编辑")
        );
        assert!(client.snapshot().await.unwrap().runs.is_empty());
        desktop.close().await.unwrap();
        client.shutdown().await.unwrap();
        application.shutdown().await.unwrap();
    }
}

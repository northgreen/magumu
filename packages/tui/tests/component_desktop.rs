mod support;
use composition_compat::{Definition, Loader, Value};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::collections::BTreeMap;
#[tokio::test]
async fn replacing_a_builtin_content_provider_changes_the_actual_rendered_buffer()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let application = Application::new();
        application.start().await.unwrap();
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = start_in_application(
            application.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([(
                "demo".into(),
                std::rc::Rc::new(DemoModel) as std::rc::Rc<dyn Model>,
            )]),
            Tools::in_application(application.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let agent = client
            .command(Command::CreateAgent {
                name: "reader".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: root.path().into(),
            })
            .await
            .unwrap();
        let desktop = DesktopSession::mount(&client, Bindings::default())
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Paste("草稿不受内容替换影响".into()))
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Prepare {
                width: 100,
                height: 30,
            })
            .await
            .unwrap();
        let before = desktop.inspect().await.unwrap();
        let conversation = before
            .buffers
            .iter()
            .find(|buffer| buffer.title == format!("会话 {agent}"))
            .unwrap()
            .id;
        let name = magumu_tui::components::content::interface(
            magumu_tui::BufferKind::Conversation,
        );
        let old = application.provider(&name).await.unwrap().unwrap();
        // 只替换内容提供者；下面必须仍找到同一 Buffer 和未发送草稿。
        application.retire(old.fiber).await.unwrap();
        let mut loader =
            Loader::new(application.executor(), application.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let source = format!(
            r#"return function(ctx)
            local p=protocol(ctx)
            local provider=ctx:object(ctx:describe('{name}'),{{project=function(args)
                local evidence=p.call(args[2],'ui.content_source/v2','read',{{{{section='agents',limit=10}}}})
                assert(evidence.case=='ok' and evidence.value.value['_0'][1].name=='reader')
                local span={{
                    text='Lua替换后的内置会话面板',
                    style={{groups={{'diagnostic.success'}},add=1}},
                }}
                return p.output('{name}','project',{{
                    lines={{{{spans={{span}}}}}},
                }})
            end}})
            ctx:provide('{name}',function() return provider end)
        end"#
        );
        application
            .mount(
                loader
                    .load(Definition {
                        name: "lua-conversation-provider".into(),
                        backend: "lua".into(),
                        source: support::lua(source),
                        inject: vec![],
                        provide: vec![name],
                    })
                    .unwrap(),
                composition_core::View::default(),
            )
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Prepare {
                width: 100,
                height: 30,
            })
            .await
            .unwrap();
        let after = desktop.inspect().await.unwrap();
        let changed = after
            .buffers
            .iter()
            .find(|buffer| buffer.text == "Lua替换后的内置会话面板")
            .unwrap_or_else(|| panic!("{after:?}"));
        assert_eq!(changed.id, conversation);
        assert!(
            after
                .buffers
                .iter()
                .any(|buffer| buffer.text == "草稿不受内容替换影响")
        );
        assert!(client.snapshot().await.unwrap().runs.is_empty());
        desktop.close().await.unwrap();
        client.shutdown().await.unwrap();
        application.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn lua_panel_replacement_preserves_buffer_draft_and_tiled_windows_and_reclaims_float()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let application = Application::new();
        application.start().await.unwrap();
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = start_in_application(
            application.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([(
                "demo".into(),
                std::rc::Rc::new(DemoModel) as std::rc::Rc<dyn Model>,
            )]),
            Tools::in_application(application.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let agent = client
            .command(Command::CreateAgent {
                name: "ui".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: root.path().into(),
            })
            .await
            .unwrap();
        let desktop = DesktopSession::mount(&client, Bindings::default())
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Paste("保留这份未发送草稿".into()))
            .await
            .unwrap();
        let draft = desktop
            .inspect()
            .await
            .unwrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.text == "保留这份未发送草稿")
            .unwrap();
        let interfaces = application.interfaces();
        interfaces.declare("test.panel/v1").unwrap();
        let mut loader = Loader::new(application.executor(), interfaces);
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let source = r#"return function(ctx)
            local desktop=ctx:require('ui.desktop/v3')
            local buffer=desktop:attach('extension.panel','扩展面板')
            buffer:update(buffer:revision(),'第一版内容')
            buffer:open(false)
            buffer:open(true)
            ctx:provide('test.panel/v1',function() return buffer end)
            return function(cleanup) buffer:update(buffer:revision(),'已完成清理') end
        end"#;
        let provider = application
            .mount(
                loader
                    .load(Definition {
                        name: "lua-panel".into(),
                        backend: "lua".into(),
                        source: source.into(),
                        inject: vec!["ui.desktop/v3".into()],
                        provide: vec!["test.panel/v1".into()],
                    })
                    .unwrap(),
                composition_core::View::default(),
            )
            .await
            .unwrap();
        let first = desktop.inspect().await.unwrap();
        let panel = first
            .buffers
            .iter()
            .find(|buffer| buffer.text == "第一版内容")
            .unwrap();
        let panel_id = panel.id;
        assert_eq!(
            first
                .windows
                .iter()
                .filter(|window| window.buffer == panel_id)
                .count(),
            2
        );
        assert!(first.windows.iter().any(|window| window.buffer == panel_id
            && first.tabs.iter().any(|tab| {
                tab.windows
                    .iter()
                    .any(|member| member.id == window.id && member.floating)
            })));
        let reader = application
            .scope("panel-reader", vec!["test.panel/v1".into()])
            .await
            .unwrap();
        let Value::Object(old) = reader
            .context()
            .call("test.panel/v1", Value::Null)
            .await
            .unwrap()
        else {
            panic!("expected Buffer object")
        };
        reader.close().await.unwrap();
        let independent =
            application.scope("independent", vec![]).await.unwrap();
        application.retire(provider).await.unwrap();
        assert!(
            old.invoke(&independent.context(), "revision", vec![])
                .await
                .is_err()
        );
        let offline = desktop.inspect().await.unwrap();
        assert_eq!(
            offline
                .buffers
                .iter()
                .find(|buffer| buffer.id == panel_id)
                .unwrap()
                .text,
            "已完成清理"
        );
        assert_eq!(
            offline
                .windows
                .iter()
                .filter(|window| window.buffer == panel_id)
                .count(),
            1
        );
        assert!(!offline.windows.iter().any(|window| window.buffer
            == panel_id
            && offline.tabs.iter().any(|tab| {
                tab.windows
                    .iter()
                    .any(|member| member.id == window.id && member.floating)
            })));
        let source = r#"
            return function(ctx)
                local desktop = ctx:require('ui.desktop/v3')
                local buffer = desktop:attach('extension.panel','第二版面板')
                buffer:update(buffer:revision(),'第二版内容')
            end
        "#;
        application
            .mount(
                loader
                    .load(Definition {
                        name: "replacement-panel".into(),
                        backend: "lua".into(),
                        source: source.into(),
                        inject: vec!["ui.desktop/v3".into()],
                        provide: vec![],
                    })
                    .unwrap(),
                composition_core::View::default(),
            )
            .await
            .unwrap();
        let second = desktop.inspect().await.unwrap();
        assert_eq!(
            second
                .buffers
                .iter()
                .find(|buffer| buffer.id == panel_id)
                .unwrap()
                .text,
            "第二版内容"
        );
        assert_eq!(
            second
                .buffers
                .iter()
                .find(|buffer| buffer.id == draft.id)
                .unwrap()
                .text,
            draft.text
        );
        assert_eq!(
            second
                .windows
                .iter()
                .filter(|window| window.buffer == panel_id)
                .count(),
            1
        );
        assert!(client.snapshot().await.unwrap().runs.is_empty());
        independent.close().await.unwrap();
        desktop.close().await.unwrap();
        let turn = client
            .command(Command::SendMessage {
                agent,
                text: "UI关闭后仍可调度\nbackend alive".into(),
                blocks: vec![],
            })
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let snapshot = client.snapshot().await.unwrap();
                let state = &snapshot.turns[&turn].execution.state;
                assert_ne!(state, &TaskState::Failed);
                if state == &TaskState::Completed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("UI关闭后后端消息轮次必须完成");
        client.shutdown().await.unwrap();
        application.shutdown().await.unwrap();
    }
}

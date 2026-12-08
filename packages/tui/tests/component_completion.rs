mod support;
use composition_compat::{Definition, Loader};
use composition_host::Application;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, completion},
};
use std::{collections::BTreeMap, rc::Rc};
#[tokio::test]
async fn lua_completion_changes_the_actual_candidate_and_missing_registry_does_not_trap_quit()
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
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]),
            Tools::in_application(application.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        client
            .command(Command::CreateAgent {
                name: "completion".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: root.path().into(),
            })
            .await
            .unwrap();
        let desktop = DesktopSession::mount(&client, Bindings::default())
            .await
            .unwrap();
        let previous = application
            .provider(completion::INTERFACE)
            .await
            .unwrap()
            .unwrap();
        application.retire(previous.fiber).await.unwrap();
        let mut loader =
            Loader::new(application.executor(), application.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let source = r#"return function(ctx)
            local p=protocol(ctx)
            local service=ctx:object(ctx:describe('ui.completion/v3'),{filter=function(args)
                local request=args[1]
                local choices={}
                for _,command in ipairs(request.commands) do
                    if command.name=='/help' then
                        choices[1]={
                            name=command.name,
                            generation=command.generation,
                        }
                    end
                end
                return p.output('ui.completion/v3','filter',{Ok=choices})
            end})
            ctx:provide('ui.completion/v3',function() return service end)
        end"#;
        let provider = application
            .mount(
                loader
                    .load(Definition {
                        name: "lua-completion".into(),
                        backend: "lua".into(),
                        source: support::lua(source),
                        inject: vec![],
                        provide: vec![completion::INTERFACE.into()],
                    })
                    .unwrap(),
                composition_core::View::default(),
            )
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Paste("/mo".into()))
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Tab,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        let mut changes = desktop.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if desktop
                    .inspect()
                    .await
                    .unwrap()
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text == "/help ")
                {
                    break;
                }
                changes.changed().await.unwrap();
            }
        })
        .await
        .expect("普通Tab实际使用替换后的Lua候选策略");
        assert!(client.snapshot().await.unwrap().tasks.is_empty());
        desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            )))
            .await
            .unwrap();
        application.retire(provider).await.unwrap();
        desktop
            .dispatch(InputAction::Paste("/mo".into()))
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Tab,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        let unavailable = desktop.inspect().await.unwrap();
        assert!(!unavailable.buffers.iter().any(|buffer| {
            buffer.title == "斜杠命令"
                && unavailable.windows.iter().any(|window| {
                    window.buffer == buffer.id
                        && unavailable.tabs.iter().any(|tab| {
                            tab.windows.iter().any(|member| {
                                member.id == window.id && member.floating
                            })
                        })
                })
        }));
        assert!(client.snapshot().await.unwrap().tasks.is_empty());
        let registry = application
            .provider(magumu_tui::components::command_registry::INTERFACE)
            .await
            .unwrap()
            .unwrap();
        application.retire(registry.fiber).await.unwrap();
        let quit = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            desktop.dispatch(InputAction::Key(KeyEvent::new(
                KeyCode::Char('d'),
                KeyModifiers::CONTROL,
            ))),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(quit.quitting);
        desktop.close().await.unwrap();
        client.shutdown().await.unwrap();
        application.shutdown().await.unwrap();
    }
}

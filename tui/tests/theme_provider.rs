//! 配色来源是独立core提供者；坏替换保留原主题，内容组件不获得控制入口
use composition_compat::{ComponentValue, Effect, Object};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, theme_provider},
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
fn theme(cyclic: bool) -> magumu_tui::scene::highlight::Theme {
    use magumu_tui::scene::highlight::{Assignment, Theme};
    let (name, assignment) = if cyclic {
        ("a", Assignment::Link { group: "a".into() })
    } else {
        (
            "tool.title",
            Assignment::Style {
                foreground: Some("blue".into()),
                background: None,
                add: vec![],
                remove: vec![],
            },
        )
    };
    Theme {
        palette: BTreeMap::new(),
        groups: BTreeMap::from([(name.into(), assignment)]),
    }
}
#[tokio::test]
async fn replacing_theme_data_changes_style_without_reexecuting_content_and_bad_sources_are_cached()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let magumu_run_controller::StartedSession {
                client,
                runtime: _runtime,
            } = start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let appearance = desktop.appearance().unwrap();
            appearance
                .select(appearance.theme().revision, "provider")
                .await
                .unwrap();
            appearance
                .reload(&app, &desktop.owner_context())
                .await
                .unwrap();
            let before = appearance.theme();
            assert!(before.assigned("tool.title"));
            let provider = app
                .provider(theme_provider::INTERFACE)
                .await
                .unwrap()
                .unwrap();
            app.retire(provider.fiber).await.unwrap();
            let count = Rc::new(Cell::new(0));
            let called = count.clone();
            let service = app
                .provide(theme_provider::contract(), move |owner, executor| {
                    let called = called.clone();
                    Box::pin(async move {
                        Object::export(
                            &executor,
                            owner,
                            theme_provider::contract(),
                            move |_, _, _| {
                                called.set(called.get() + 1);
                                Box::pin(async {
                                    Ok(Effect::read(theme(false).into_value()?))
                                })
                            },
                        )
                    })
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    desktop
                        .dispatch(InputAction::Prepare {
                            width: 100,
                            height: 30,
                        })
                        .await
                        .unwrap();
                    if appearance.theme().revision > before.revision {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let valid = appearance.theme();
            assert_eq!(
                valid.style("tool.title").fg,
                Some(ratatui::style::Color::Blue)
            );
            assert!(client.snapshot().await.unwrap().runs.is_empty());
            assert_eq!(count.get(), 1);
            service.retire().await.unwrap();
            let bad_count = Rc::new(Cell::new(0));
            let calls = bad_count.clone();
            let bad = app
                .provide(theme_provider::contract(), move |owner, executor| {
                    let calls = calls.clone();
                    Box::pin(async move {
                        Object::export(
                            &executor,
                            owner,
                            theme_provider::contract(),
                            move |_, _, _| {
                                calls.set(calls.get() + 1);
                                Box::pin(async {
                                    Ok(Effect::read(theme(true).into_value()?))
                                })
                            },
                        )
                    })
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    desktop
                        .dispatch(InputAction::Prepare {
                            width: 100,
                            height: 30,
                        })
                        .await
                        .unwrap();
                    if bad_count.get() > 0 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..3 {
                desktop
                    .dispatch(InputAction::Prepare {
                        width: 100,
                        height: 30,
                    })
                    .await
                    .unwrap();
            }
            assert!(std::sync::Arc::ptr_eq(&valid, &appearance.theme()));
            assert_eq!(bad_count.get(), 1, "坏代次不因刷新重复读取");
            bad.retire().await.unwrap();
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await
}

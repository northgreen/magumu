//! 真桌面注册链：命令开窗、只读数据与 owner 撤销。
use super::*;
use magumu_run_controller::{
    AgentSettings, DemoModel, Journal, Model, Snapshot, Tools,
    start_in_application,
};
use magumu_tui::{Bindings, components::DesktopSession};
use std::{collections::BTreeMap, rc::Rc, time::Duration};

#[tokio::test(flavor = "current_thread")]
async fn registered_navigation_preserves_data_and_retires_with_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            app.configure_execution(composition_host::ExecutionSettings {
                workers: 1,
                cpu_concurrency: 1,
                ..Default::default()
            })
            .await
            .unwrap();
            let client = start_in_application(
                app.clone(),
                AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let owner = app
                .scope_in(
                    &desktop.owner_context(),
                    "group-owner",
                    vec![
                        command_registry::INTERFACE.into(),
                        "ui.group_control/v1".into(),
                    ],
                )
                .await
                .unwrap();
            let caller = app
                .scope_root(
                    "group-navigation-test",
                    vec![
                        command_registry::INTERFACE.into(),
                        "ui.command_control/v3".into(),
                    ],
                )
                .await
                .unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), async {
                install(&app, &owner.context()).await?;
                let directory = command_registry::CommandDirectoryClient::new(
                    caller.require(command_registry::INTERFACE).await?,
                    caller.context(),
                )?;
                let control = command_registry::CommandControlClient::new(
                    caller.require("ui.command_control/v3").await?,
                    caller.context(),
                )?;
                let commands = directory.snapshot().await?;
                let spec = commands
                    .iter()
                    .find(|c| c.name == "/group")
                    .ok_or_else(|| invalid("群命令未注册"))?;
                let before = client.snapshot().await?.collaboration;
                for text in ["/group", "/group create"] {
                    let execution = control
                        .execute(command_registry::Invocation {
                            text: text.into(),
                            generation: spec.generation,
                            window: None,
                            buffer: None,
                            agent: None,
                        })
                        .await??;
                    assert!(matches!(
                        execution,
                        command_registry::Execution::Notice(_)
                    ));
                }
                assert_eq!(client.snapshot().await?.collaboration, before);
                let shown = desktop.inspect().await?;
                assert!(shown.buffers.iter().any(|b| b.title == "群列表"));
                assert!(shown.buffers.iter().any(|b| b.title == "群表单说明"));
                owner.close().await?;
                assert!(
                    !directory
                        .snapshot()
                        .await?
                        .iter()
                        .any(|c| c.name == "/group")
                );
                Ok::<(), Box<dyn std::error::Error>>(())
            })
            .await;
            // 保存验证结果后统一排空所有受管资源。
            let caller_closed = caller.close().await;
            let desktop_closed = desktop.close().await;
            let client_closed = client.shutdown().await;
            let app_closed = app.shutdown().await;
            assert!(caller_closed.is_ok());
            assert!(desktop_closed.is_ok());
            assert!(client_closed.is_ok());
            assert!(app_closed.is_ok());
            assert_eq!(app.executor().live_endpoints(), 0);
            assert!(matches!(result, Ok(Ok(()))), "{result:?}");
        })
        .await;
}

//! 动作等待与实际调用分开回收；用通知控制迟到结果，不依赖固定睡眠。
use composition_compat::{
    ComponentValue, Contract, Effect, InterfaceId, Method, Object, Shape, Value,
};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, action_registry},
    keymap::parse_key,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::Notify;

#[derive(Default)]
struct Probe {
    calls: Cell<usize>,
    entered: Notify,
    release: Notify,
    completed: Notify,
}

async fn setup() -> (Application, Client, DesktopSession, tempfile::TempDir) {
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
            name: "lifecycle".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: dir.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    (app, client, desktop, dir)
}

async fn register_probe(
    app: &Application,
    desktop: &DesktopSession,
    probe: Rc<Probe>,
) -> composition_host::Service {
    let contract = Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "actions".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "ready".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    };
    let service = app
        .provide_in(
            &desktop.owner_context(),
            contract.clone(),
            vec![action_registry::INTERFACE.into()],
            move |owner, executor| {
                let contract = contract.clone();
                let probe = probe.clone();
                Box::pin(async move {
                    let registry = owner
                        .require_object(action_registry::INTERFACE)
                        .await?;
                    let handler = Object::export(
                        &executor,
                        owner.clone(),
                        action_registry::handler_contract(),
                        move |_, _, _| {
                            let probe = probe.clone();
                            Box::pin(async move {
                                probe.calls.set(probe.calls.get() + 1);
                                probe.entered.notify_one();
                                probe.release.notified().await;
                                probe.completed.notify_one();
                                Ok(Effect::read(Value::String(
                                    "外部动作完成".into(),
                                )))
                            })
                        },
                    )?;
                    let descriptor = action_registry::Descriptor {
                        id: "example.slow".into(),
                        name: "受控慢动作".into(),
                        scope: "global".into(),
                        description: "受控慢动作".into(),
                        version: 1,
                        parameters: Shape::String,
                        types: BTreeMap::new(),
                    };
                    registry
                        .invoke(
                            &owner,
                            "register",
                            vec![
                                descriptor.into_value()?,
                                Value::Object(handler),
                            ],
                        )
                        .await?;
                    Object::export(&executor, owner, contract, |_, _, _| {
                        Box::pin(async { Ok(Effect::read(Value::Null)) })
                    })
                })
            },
        )
        .await
        .unwrap();
    let config = serde_json::from_str(
        r#"{"global":[{
            "keys":["F2"],"action":"example.slow","args":"request"
        }]}"#,
    )
    .unwrap();
    desktop
        .dispatch(InputAction::ConfigureKeymap(config))
        .await
        .unwrap();
    service
}

async fn key(
    desktop: &DesktopSession,
    name: &str,
) -> Result<magumu_tui::components::InputReply> {
    desktop.dispatch(InputAction::Key(parse_key(name)?)).await
}

async fn wait_message(desktop: &DesktopSession, text: &str) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if desktop.inspect().await.unwrap().message.contains(text) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn wait_entered(probe: &Probe) {
    tokio::time::timeout(Duration::from_secs(2), probe.entered.notified())
        .await
        .unwrap();
}

#[tokio::test]
async fn external_actions_validate_arguments_do_not_block_keys_and_report_busy()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            let probe = Rc::new(Probe::default());
            let service = register_probe(&app, &desktop, probe.clone()).await;

            // 参数与公开版本错误都不能进入真实处理器。
            assert!(
                desktop
                    .dispatch(InputAction::Invoke {
                        action: "example.slow".into(),
                        args: serde_json::json!(1),
                    })
                    .await
                    .is_err()
            );
            assert!(
                desktop
                    .dispatch(InputAction::Invoke {
                        action: "example.slow@2".into(),
                        args: serde_json::json!("request"),
                    })
                    .await
                    .is_err()
            );
            assert_eq!(probe.calls.get(), 0);

            key(&desktop, "F2").await.unwrap();
            wait_entered(&probe).await;
            tokio::time::timeout(
                Duration::from_millis(100),
                key(&desktop, "a"),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(key(&desktop, "F2").await.is_err());
            probe.release.notify_one();
            wait_message(&desktop, "外部动作完成").await;
            probe.completed.notified().await;
            assert_eq!(probe.calls.get(), 1);
            assert!(
                desktop
                    .inspect()
                    .await
                    .unwrap()
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text == "a")
            );

            // 先清草稿，再取消等待。core调用未结束时不能重复执行。
            key(&desktop, "Ctrl+c").await.unwrap();
            key(&desktop, "F2").await.unwrap();
            wait_entered(&probe).await;
            key(&desktop, "Ctrl+c").await.unwrap();
            wait_message(&desktop, "已取消动作等待").await;
            assert!(matches!(
                key(&desktop, "F2").await,
                Err(Error::InvalidTransition(message))
                    if message == "动作仍在收尾"
            ));
            let retry_message = desktop.inspect().await.unwrap().message;
            assert!(retry_message.contains("动作仍在收尾"));
            assert_eq!(probe.calls.get(), 2);
            probe.release.notify_one();
            tokio::time::timeout(
                Duration::from_secs(3),
                probe.completed.notified(),
            )
            .await
            .unwrap();
            // 退役等待真实调用租约完成，再经控制面核验最终反馈。
            tokio::time::timeout(Duration::from_secs(3), service.retire())
                .await
                .unwrap()
                .unwrap();
            let message = desktop.inspect().await.unwrap().message;
            // 再次按键产生了新的拒重入反馈，迟到结果须保持该最新反馈。
            assert_eq!(message, retry_message);
            assert_eq!(probe.calls.get(), 2);

            // close等待真实调用收尾；迟到成功提示不能覆盖已取消状态。
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn late_action_result_is_rejected_after_focus_moves_and_retirement_removes_handler()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            let probe = Rc::new(Probe::default());
            let service = register_probe(&app, &desktop, probe.clone()).await;

            key(&desktop, "F2").await.unwrap();
            wait_entered(&probe).await;
            key(&desktop, "Ctrl+w").await.unwrap();
            key(&desktop, "v").await.unwrap();
            probe.release.notify_one();
            wait_message(&desktop, "结果未提交").await;
            assert_ne!(
                desktop.inspect().await.unwrap().message,
                "外部动作完成"
            );
            assert_eq!(probe.calls.get(), 1);

            app.retire(service.component).await.unwrap();
            let _ = key(&desktop, "F2").await;
            let error = desktop
                .dispatch(InputAction::Invoke {
                    action: "example.slow".into(),
                    args: serde_json::json!("request"),
                })
                .await;
            match error {
                Err(Error::InvalidArguments(message)) => {
                    assert_eq!(message, "Action参数不符合契约：example.slow");
                }
                Err(other) => panic!("卸载后的错误类型：{other:?}"),
                Ok(_) => panic!("卸载后的动作不应成功"),
            }
            assert_eq!(probe.calls.get(), 1, "卸载后的绑定不能重放处理器");
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

//! 原生工具观察者回归：背压、进度、panic 与取消均须回收任务并保留明确错误
use super::*;
use composition_compat::{Effect, Object, Value as Wire};
#[test]
fn generated_tool_and_observer_reject_previous_wire_contracts() {
    use composition_compat::{Method, Shape};
    use std::collections::BTreeMap;
    let observer_id = InterfaceId {
        major: 1,
        ..identity("tool_observer")
    };
    let previous_observer = Contract {
        interface: observer_id.clone(),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "authorize".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "cancelled".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "progress".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
        ]),
    };
    assert_ne!(
        observer_contract().fingerprint().unwrap(),
        previous_observer.fingerprint().unwrap()
    );
    let spec = ToolSpec {
        default_policy: None,
        name: "s".into(),
        description: "sample".into(),
        generation: 42,
        input: serde_json::json!({"type":"object"}),
        output: serde_json::json!({"type":"object"}),
        permission: Permission::Read,
        parallel: true,
    };
    let previous = Contract {
        interface: InterfaceId {
            major: 1,
            ..identity("tool_73_42")
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "execute".into(),
            Method {
                arguments: vec![Shape::String, Shape::Object(observer_id)],
                output: Shape::String,
            },
        )]),
    };
    assert_ne!(
        contract(&spec).fingerprint().unwrap(),
        previous.fingerprint().unwrap()
    );
}
use std::time::Duration;

#[tokio::test]
async fn progress_failure_cleanup_unblocks_a_backpressured_tool_and_joins_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let cancel = CancellationToken::new();
            let token = cancel.clone();
            let (sender, progress) = mpsc::channel(1);
            sender.send("queued".into()).await.unwrap();
            let (entered, waiting) = tokio::sync::oneshot::channel();
            let finished = Rc::new(std::cell::Cell::new(false));
            let proof = finished.clone();
            let task = tokio::task::spawn_local(async move {
                entered.send(()).unwrap();
                assert!(sender.send("blocked".into()).await.is_err());
                assert!(token.is_cancelled());
                proof.set(true);
                Ok(ToolOutput::from(serde_json::Value::Null))
            });
            waiting.await.unwrap();
            tokio::time::timeout(
                Duration::from_secs(1),
                cancel_native_tool(task, progress, &cancel),
            )
            .await
            .unwrap();
            assert!(finished.get(), "返回前必须已经回收工具任务");
        })
        .await;
}

#[tokio::test]
async fn completion_drains_progress_in_order_and_keeps_tool_or_panic_result() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let scope = application
                .scope("test.tool-completion", vec![])
                .await
                .unwrap();
            let received = Rc::new(RefCell::new(Vec::new()));
            let captured = received.clone();
            let observer = Object::export(
                &application.executor(),
                scope.context(),
                observer_contract(),
                move |_, method, args| {
                    let captured = captured.clone();
                    Box::pin(async move {
                        assert_eq!(method, "progress");
                        let Wire::String(text) = &args[0] else {
                            unreachable!()
                        };
                        captured.borrow_mut().push(text.clone());
                        Ok(Effect::read(Wire::Null))
                    })
                },
            )
            .unwrap();
            let observer =
                ToolObserverClient::new(observer, scope.context()).unwrap();
            for panic in [false, true] {
                received.borrow_mut().clear();
                let (sender, mut progress) = mpsc::channel(4);
                let task = tokio::task::spawn_local(async move {
                    sender.send("first".into()).await.unwrap();
                    sender.send("last".into()).await.unwrap();
                    assert!(!panic, "test tool panic after progress");
                    Err(Error::InvalidArguments("tool error".into()))
                });
                let result =
                    finish_native_tool(task.await, &mut progress, &observer)
                        .await;
                assert_eq!(&*received.borrow(), &["first", "last"]);
                if panic {
                    assert!(matches!(result, Err(Error::PartialEffects(_))));
                } else {
                    assert_eq!(
                        result,
                        Err(Error::InvalidArguments("tool error".into()))
                    );
                }
            }
            scope.close().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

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

struct PreparingTool {
    finished: Rc<std::cell::Cell<bool>>,
    calls: Rc<std::cell::Cell<usize>>,
    retire: Option<Rc<tokio::sync::Notify>>,
}

#[tokio::test]
async fn preparing_tool_backpressure_keeps_cancel_and_retirement_live() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for retire in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let app = Application::new();
                app.start().await.unwrap();
                let scope =
                    app.scope("test.prepare-pressure", vec![]).await.unwrap();
                let (progress, received) = mpsc::channel(1);
                progress.try_send("occupied".into()).unwrap();
                let cancel = CancellationToken::new();
                let checks = Rc::new(std::cell::Cell::new(0));
                let proof = checks.clone();
                let observer = Rc::new(ToolObserver {
                    cancel: cancel.clone(),
                    progress: Rc::new(RefCell::new(Some(progress.clone()))),
                    authorization: RefCell::new(Some(Box::new(move || {
                        Box::pin(async move {
                            proof.set(proof.get() + 1);
                            Ok(())
                        })
                    }))),
                })
                .export(&app.executor(), scope.context())
                .unwrap();
                let observer =
                    ToolObserverClient::new(observer, scope.context()).unwrap();
                let baseline = progress.strong_count();
                let finished = Rc::new(std::cell::Cell::new(false));
                let calls = Rc::new(std::cell::Cell::new(0));
                let retired = Rc::new(tokio::sync::Notify::new());
                let tool = Rc::new(PreparingTool {
                    finished: finished.clone(),
                    calls: calls.clone(),
                    retire: retire.then(|| retired.clone()),
                });
                let input = Invocation {
                    subject: ExecutionSubject::ConversationTurn(1),
                    agent: 1,
                    task: 1,
                    run: 1,
                    workspace: root.path().to_owned().into(),
                    arguments: crate::protocol::data(serde_json::json!({}))
                        .unwrap(),
                };
                let context = scope.context();
                let pending = tokio::task::spawn_local(async move {
                    execute_native(tool, context, observer, input).await
                });
                // progress方法仅在真实发送时克隆Sender，握手证明RPC已被背压挂起。
                tokio::time::timeout(Duration::from_secs(1), async {
                    while progress.strong_count() == baseline {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                assert!(!finished.get());
                if retire {
                    retired.notify_one();
                } else {
                    cancel.cancel();
                }
                let result =
                    tokio::time::timeout(Duration::from_secs(1), pending)
                        .await
                        .unwrap()
                        .unwrap();
                if retire {
                    assert_eq!(
                        result,
                        Err(Error::Lsp(crate::lsp::Failure::Retired))
                    );
                } else {
                    assert!(
                        matches!(result, Err(Error::Cancelled)),
                        "result={result:?}"
                    );
                }
                // raw调用方在结束观察前，先关闭自己拥有的惯性取消等待。
                cancel.cancel();
                assert!(finished.get());
                assert_eq!(calls.get(), 0);
                assert_eq!(checks.get(), 0);
                assert_eq!(received.len(), 1);
                scope.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }
        })
        .await;
}

impl Tool for PreparingTool {
    fn prepare(&self, context: ToolContext) -> LocalFuture<Result<()>> {
        let finished = self.finished.clone();
        let retired = self.retire.clone();
        Box::pin(async move {
            context.progress.send("preparing".into()).await.unwrap();
            if let Some(retired) = retired {
                retired.notified().await;
                finished.set(true);
                return Err(Error::Lsp(crate::lsp::Failure::Retired));
            }
            context.cancel.cancelled().await;
            finished.set(true);
            Err(Error::Cancelled)
        })
    }
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        self.calls.set(self.calls.get() + 1);
        Box::pin(async { Ok(serde_json::json!({})) })
    }
}

#[tokio::test]
async fn preparing_tool_forwards_progress_and_drains_before_returning() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for closed_progress in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let app = Application::new();
                app.start().await.unwrap();
                let tools = Tools::in_application(app.clone());
                let finished = Rc::new(std::cell::Cell::new(false));
                let calls = Rc::new(std::cell::Cell::new(0));
                let checks = Rc::new(std::cell::Cell::new(0));
                let registration = tools
                    .register(
                        ToolSpec {
                            name: "prepare.probe".into(),
                            description: "准备阶段".into(),
                            input: serde_json::json!({"type": "object"}),
                            output: serde_json::json!({"type": "object"}),
                            permission: Permission::Read,
                            parallel: true,
                            generation: 0,
                            default_policy: None,
                        },
                        PreparingTool {
                            finished: finished.clone(),
                            calls: calls.clone(),
                            retire: None,
                        },
                    )
                    .unwrap();
                tools.ready().await.unwrap();
                let spec = tools.snapshot().pop().unwrap();
                let cancel = CancellationToken::new();
                let (progress, received) = mpsc::channel(8);
                let mut received = (!closed_progress).then_some(received);
                let context = ToolContext {
                    subject: ExecutionSubject::ConversationTurn(1),
                    agent: 1,
                    task: 1,
                    run: 1,
                    workspace: root.path().into(),
                    cancel: cancel.clone(),
                    progress,
                };
                let proof = checks.clone();
                let pending = tokio::task::spawn_local(async move {
                    tools
                        .execute_checked(
                            &spec,
                            context,
                            serde_json::json!({}),
                            move || {
                                Box::pin(async move {
                                    proof.set(proof.get() + 1);
                                    Ok(())
                                })
                            },
                        )
                        .await
                });
                if let Some(received) = &mut received {
                    let message = tokio::time::timeout(
                        Duration::from_secs(1),
                        received.recv(),
                    )
                    .await
                    .unwrap();
                    assert_eq!(message.as_deref(), Some("preparing"));
                    assert!(!finished.get());
                    cancel.cancel();
                }
                let result =
                    tokio::time::timeout(Duration::from_secs(1), pending)
                        .await
                        .unwrap()
                        .unwrap();
                if closed_progress {
                    assert!(matches!(result, Err(Error::Protocol(_))));
                } else {
                    assert_eq!(result, Err(Error::Cancelled));
                }
                assert!(finished.get(), "准备调用已完成合作式收尾");
                assert_eq!(checks.get(), 0, "准备失败未越过实时授权边界");
                assert_eq!(calls.get(), 0);
                drop(registration);
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }
        })
        .await;
}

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

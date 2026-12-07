use super::*;
use composition_compat::{Value, portable::ServiceObject};

fn local_object(object: ServiceObject) -> composition_compat::Object {
    match object.into_value() {
        Value::Object(object) => object,
        _ => panic!("local object required"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn prepared_contracts_keep_fresh_endpoints_and_owner_epochs() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = crate::Application::new();
            app.start().await.unwrap();
            let main = std::thread::current().id();
            let (contracts, thread) = app
                .compute()
                .run(0, || {
                    (PublishedContracts::new(), std::thread::current().id())
                })
                .await
                .unwrap();
            assert_ne!(thread, main);
            let contracts = contracts.unwrap();
            let caller = app.scope("contract-caller", vec![]).await.unwrap();
            let owner = app.scope("contract-owner", vec![]).await.unwrap();
            let ctx = CallContext::local(
                caller.context(),
                owner.context(),
                app.executor(),
            );
            let observer = ServiceRef::<k::Observer>::new(
                ctx.publish(Rc::new(k::Observer(Rc::new(|_, _| {
                    Box::pin(async { Ok(Ok(())) })
                }))))
                .unwrap(),
            )
            .unwrap();
            let control = k::Control {
                signal: ServiceRef::new(
                    ctx.publish_prepared(
                        Rc::new(k::Signal::default()),
                        &contracts.signal,
                    )
                    .unwrap(),
                )
                .unwrap(),
            };
            let request = k::model::Request {
                id: "fresh-model".into(),
                messages: vec![],
                tools: vec![],
                thinking: k::model::Thinking::Adaptive,
                output_limit: None,
                cache_key: None,
            };
            let call = k::content::Call {
                id: k::InvocationId("fresh-call".into()),
                tool: "fixture".into(),
                arguments: composition_compat::Data::Null,
            };
            let batch = k::BatchRef {
                execution: k::ExecutionId("fresh-execution".into()),
                turn: 0,
                calls: vec![call.clone()],
                generation: "frozen".into(),
            };
            let mut models = Vec::new();
            let mut tools = Vec::new();
            for code in ["first", "second"] {
                let model = k::Model(Rc::new(move |_, _| {
                    Box::pin(async move {
                        Ok(Err(k::CallFailure::kernel(
                            k::FailureKind::Provider,
                            code,
                            "fresh model",
                        )))
                    })
                }));
                let tool = k::ToolExecutor(Rc::new(move |_, _| {
                    Box::pin(async move {
                        Ok(Err(k::CallFailure::kernel(
                            k::FailureKind::Provider,
                            code,
                            "fresh tool",
                        )))
                    })
                }));
                let model = local_object(
                    ctx.publish_prepared(Rc::new(model), &contracts.model)
                        .unwrap(),
                );
                let tool = local_object(
                    ctx.publish_prepared(Rc::new(tool), &contracts.tools)
                        .unwrap(),
                );
                let result = model
                    .invoke(
                        &caller.context(),
                        "generate",
                        vec![
                            request.clone().into_value().unwrap(),
                            observer.clone().into_value().unwrap(),
                            control.clone().into_value().unwrap(),
                        ],
                    )
                    .await
                    .unwrap();
                let failure =
                    std::result::Result::<(), k::CallFailure>::from_value(
                        result,
                    )
                    .unwrap()
                    .unwrap_err();
                assert_eq!(failure.code, code);
                let result = tool
                    .invoke(
                        &caller.context(),
                        "prepare",
                        vec![
                            batch.clone().into_value().unwrap(),
                            call.clone().into_value().unwrap(),
                            control.clone().into_value().unwrap(),
                        ],
                    )
                    .await
                    .unwrap();
                let failure = std::result::Result::<
                    ServiceRef<k::PreparedCall>,
                    k::CallFailure,
                >::from_value(result)
                .unwrap()
                .err()
                .unwrap();
                assert_eq!(failure.code, code);
                models.push(model);
                tools.push(tool);
            }
            assert_ne!(models[0].identity(), models[1].identity());
            assert_ne!(tools[0].identity(), tools[1].identity());
            let args = vec![
                request.into_value().unwrap(),
                observer.into_value().unwrap(),
                control.into_value().unwrap(),
            ];
            owner.close().await.unwrap();
            for model in models {
                assert!(
                    model
                        .invoke(&caller.context(), "generate", args.clone())
                        .await
                        .is_err()
                );
            }
            let args = vec![
                batch.into_value().unwrap(),
                call.into_value().unwrap(),
                args[2].clone(),
            ];
            for tool in tools {
                assert!(
                    tool.invoke(&caller.context(), "prepare", args.clone())
                        .await
                        .is_err()
                );
            }
            caller.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

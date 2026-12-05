use super::*;
use magumu_agent::{content as c, model as m};
use std::time::Duration;

fn request(ctx: &CallContext) -> Reply {
    let contracts = PublishedContracts::new().unwrap();
    let model = k::Model(Rc::new(|_, _| {
        Box::pin(async { Ok(Err(k::CallFailure::cancelled())) })
    }));
    let executor = k::ToolExecutor(Rc::new(|_, _| {
        Box::pin(async { Ok(Err(k::CallFailure::cancelled())) })
    }));
    let definition = m::ToolDefinition {
        name: "fixture".into(),
        description: "managed fixture".into(),
        input_schema: composition_compat::Data::Null,
    };
    let mut message = c::Message::assistant();
    message.text = "long output".repeat(8192);
    Ok(k::NextTurn::Request(Box::new(k::PreparedTurn {
        request: m::Request {
            id: "encoding-regression".into(),
            messages: vec![message],
            tools: vec![definition.clone()],
            thinking: m::Thinking::Adaptive,
            output_limit: None,
            cache_key: None,
        },
        model: ServiceRef::new(
            ctx.publish_prepared(Rc::new(model), &contracts.model)
                .unwrap(),
        )
        .unwrap(),
        tools: vec![k::ToolBinding {
            definition,
            generation: "frozen-generation".into(),
            serial: true,
            executor: ServiceRef::new(
                ctx.publish_prepared(Rc::new(executor), &contracts.tools)
                    .unwrap(),
            )
            .unwrap(),
        }],
        serial: true,
    })))
}

#[tokio::test(flavor = "current_thread")]
async fn raw_turn_return_matches_generated_shape_and_retains_services() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = crate::Application::new();
            app.start().await.unwrap();
            let scope = app.scope("raw-turn-test", vec![]).await.unwrap();
            let ctx = CallContext::local(
                scope.context(),
                scope.context(),
                app.executor(),
            );
            let reply = request(&ctx);
            let expected =
                Reply::from_value(reply.clone().into_value().unwrap())
                    .unwrap()
                    .unwrap();
            let captured = reply.clone();
            let compute = app.compute();
            let handler = Rc::new(move |ctx: CallContext, method, args| {
                let reply = captured.clone();
                let compute = compute.clone();
                Box::pin(async move {
                    let (_, control) = decode(method, args)?;
                    assert_eq!(
                        control.status(&ctx).await?,
                        k::ControlState::Running
                    );
                    Ok(CallEffect::read(encode(compute, reply).await?))
                }) as composition_compat::LocalFuture<_>
            });
            let contracts = PublishedContracts::new().unwrap();
            let object = ctx
                .publish_handler_descriptor(contracts.turns, handler)
                .unwrap();
            let signal = ctx.publish(Rc::new(k::Signal::default())).unwrap();
            let control = k::Control {
                signal: ServiceRef::new(signal).unwrap(),
            };
            let cursor = k::facts::Cursor {
                execution: k::ExecutionId("shape-test".into()),
                turn: 0,
                previous_model: None,
                previous_batch: None,
                confirmed: None,
            };
            let decoded = k::TurnSourceClient::new(object, ctx.clone())
                .unwrap()
                .next(cursor, control)
                .await
                .unwrap()
                .unwrap();
            let (k::NextTurn::Request(expected), k::NextTurn::Request(actual)) =
                (expected, decoded)
            else {
                panic!("request shape changed")
            };
            assert_eq!(actual.request, expected.request);
            assert_eq!(
                actual.tools[0].generation,
                expected.tools[0].generation
            );
            assert!(actual.serial);
            assert!(actual.tools[0].serial);
            ServiceRef::<k::Model>::new(actual.model.object).unwrap();
            ServiceRef::<k::ToolExecutor>::new(
                actual.tools[0].executor.object.clone(),
            )
            .unwrap();
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn return_encoding_preserves_finish_failure_and_conversion_errors() {
    let pool = ComputePool::new(1, 2, 2, 1024 * 1024).unwrap();
    let finish = encode(pool.clone(), Ok(k::NextTurn::Finish)).await.unwrap();
    assert!(matches!(
        Reply::from_value(finish).unwrap(),
        Ok(k::NextTurn::Finish)
    ));
    let original = k::CallFailure::cancelled();
    let encoded = encode(pool.clone(), Err(original.clone())).await.unwrap();
    assert_eq!(Reply::from_value(encoded).unwrap().err().unwrap(), original);
    let mut malformed = k::CallFailure::cancelled();
    malformed.payload = Box::new(composition_compat::Data::Float(f64::NAN));
    let error = encode(pool.clone(), Err(malformed)).await.unwrap_err();
    assert!(matches!(error, composition_compat::Error::ValueType(_)));
    pool.close().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn return_encoding_runs_off_ui_and_drains_accepted_work() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let pool = ComputePool::new(1, 2, 2, 1024 * 1024).unwrap();
            let main = std::thread::current().id();
            let (entered, running) = tokio::sync::oneshot::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let future =
                encode_with(pool.clone(), Ok(k::NextTurn::Finish), move || {
                    entered.send(std::thread::current().id()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                });
            let task = tokio::task::spawn_local(future);
            assert_ne!(running.await.unwrap(), main);
            tokio::time::timeout(
                Duration::from_millis(100),
                tokio::time::sleep(Duration::from_millis(5)),
            )
            .await
            .unwrap();
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            assert_eq!(pool.status().active, 1);
            release.send(()).unwrap();
            pool.close().await.unwrap();
            assert_eq!(pool.status().active, 0);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn return_encoding_rejects_reserved_payload_capacity() {
    let pool = ComputePool::new(1, 1, 1, 1024).unwrap();
    let mut failure = k::CallFailure::cancelled();
    failure.code = String::with_capacity(2048);
    failure.code.push('x');
    let error = encode(pool.clone(), Err(failure)).await.unwrap_err();
    assert!(matches!(error, composition_compat::Error::PayloadTooLarge));
    assert_eq!(pool.status().active, 0);
    pool.close().await.unwrap();
}

//! 第三方能力沿core调用，Provider包装保留冻结请求及首事件重放屏障。
use composition_compat::Data;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_host::Application;
use magumu_agent::content::{ContentBlock, Message};
use magumu_agent::interfaces::{Control, Model, ModelClient};
use magumu_agent::interfaces::{Observer, ObserverClient, Signal};
use magumu_agent::model::{Finish, ModelEvent, Request, Thinking};
use magumu_model::service::{Admission, Counter, CountingInput};
use magumu_model::service::{
    ProviderBinding, ProviderFactory, ProviderFactoryClient,
};
use magumu_model::{AuditLink, Failure, ProviderSettings};
use proptest::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn managed_backend_retry_keeps_every_frozen_request_field(
        failures in 11usize..17,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap().block_on(
                tokio::task::LocalSet::new().run_until(async {
                    exercise(true, Some(2), 1).await;
                    exercise(false, Some(2), 1).await;
                    exercise(false, None, failures).await;
                    exercise(false, Some((failures + 1) as u64), failures)
                        .await;
                }),
            );
    }
}
async fn exercise(
    publish_before_failure: bool,
    maximum: Option<u64>,
    failures: usize,
) {
    let root = tempfile::tempdir().unwrap();
    let identity = root.path().file_name().unwrap().to_string_lossy();
    let app = Application::new();
    app.start().await.unwrap();
    let owner = app.scope("managed.model.test", vec![]).await.unwrap();
    let ctx =
        CallContext::local(owner.context(), owner.context(), app.executor());
    let provider: ProviderSettings =
        serde_json::from_value(serde_json::json!({
            "name": "managed", "adapter": "third-party", "endpoint": "opaque",
            "retry": {"max_attempts": maximum,
                "initial_delay_ms": 1, "max_delay_ms": 1},
            "models": [{"name": "selected", "model": "remote",
                "context_length": 8192}]
        }))
        .unwrap();
    let descriptor = magumu_model::settings::descriptor::openai_descriptor();
    let factory =
        ProviderFactory::new(provider, descriptor, false, None).unwrap();
    let factory = ProviderFactoryClient::new(
        ctx.publish(Rc::new(factory)).unwrap(),
        ctx.clone(),
    )
    .unwrap();
    let received = Rc::new(RefCell::new(Vec::new()));
    let seen = received.clone();
    let attempted = Rc::new(Cell::new(0));
    let backend = Model(Rc::new(move |ctx, (request, observer, _)| {
        seen.borrow_mut().push(request);
        let number = attempted.get() + 1;
        attempted.set(number);
        Box::pin(async move {
            let observer = ObserverClient::new(observer.object, ctx)?;
            if number <= failures {
                if publish_before_failure
                    && let Err(error) = observer
                        .emit(ModelEvent::Delta("visible".into()))
                        .await?
                {
                    return Ok(Err(error));
                }
                return Ok(Err(Failure::ModelHttp {
                    status: 503,
                    code: None,
                    message: "busy".into(),
                    retry_after_ms: Some(0),
                }
                .into_call_failure()));
            }
            observer.emit(ModelEvent::Finish(Finish::stop())).await
        })
    }));
    let admissions = Rc::new(RefCell::new(Vec::new()));
    let recorded = admissions.clone();
    let admission = Admission(Rc::new(move |_, (attempt, _)| {
        recorded.borrow_mut().push(attempt.ordinal);
        Box::pin(async { Ok(Ok(AuditLink::default())) })
    }));
    let counter = Counter(Rc::new(|_, input| {
        Box::pin(async move {
            let count = match input {
                CountingInput::Request(request) => request.id.len() as u64,
                _ => 0,
            };
            Ok(Ok(count))
        })
    }));
    let counter =
        ServiceRef::new(ctx.publish(Rc::new(counter)).unwrap()).unwrap();
    let binding = ProviderBinding {
        backend: ServiceRef::new(ctx.publish(Rc::new(backend)).unwrap())
            .unwrap(),
        counter: counter.clone(),
        admission: ServiceRef::new(ctx.publish(Rc::new(admission)).unwrap())
            .unwrap(),
    };
    let bound = factory
        .bind("selected".into(), binding)
        .await
        .unwrap()
        .unwrap();
    let model = ModelClient::new(bound.object, ctx.clone()).unwrap();
    let mut message = Message::assistant();
    message.content.push(ContentBlock::Data(Data::Bytes(
        identity.as_bytes().to_vec(),
    )));
    let request = Request {
        id: identity.to_string(),
        messages: vec![message],
        tools: vec![],
        thinking: Thinking::Adaptive,
        output_limit: Some(64),
        cache_key: None,
    };
    assert_eq!(
        factory
            .count(counter, CountingInput::Request(request.clone()))
            .await
            .unwrap()
            .unwrap(),
        request.id.len() as u64
    );
    let events = Rc::new(RefCell::new(Vec::new()));
    let recorded = events.clone();
    let observer = Observer(Rc::new(move |_, event| {
        recorded.borrow_mut().push(event);
        Box::pin(async { Ok(Ok(())) })
    }));
    let observer =
        ServiceRef::new(ctx.publish(Rc::new(observer)).unwrap()).unwrap();
    let signal = Rc::new(Signal::default());
    let control = Control {
        signal: ServiceRef::new(ctx.publish(signal).unwrap()).unwrap(),
    };
    let result = model
        .generate(request.clone(), observer, control)
        .await
        .unwrap();
    assert_eq!(result.is_ok(), !publish_before_failure);
    assert!(received.borrow().iter().all(|actual| actual == &request));
    assert_eq!(
        received.borrow().len(),
        if publish_before_failure {
            1
        } else {
            failures + 1
        }
    );
    assert_eq!(admissions.borrow().len(), received.borrow().len());
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

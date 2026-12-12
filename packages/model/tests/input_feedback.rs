mod support;

use composition_compat::portable::ServiceRef;
use magumu_agent::content::Message;
use magumu_agent::execution::CallFailure;
use magumu_agent::interfaces::{Model, ModelClient};
use magumu_agent::model::{ModelEvent, Request};
use magumu_model::input_feedback::InputTokenFeedback;
use magumu_model::service::{
    Admission, Bindings, Counter, CountingInput, ProviderBinding,
    ProviderFactory, ProviderFactoryClient,
};
use magumu_model::{
    AuditLink, Factory, FactoryClient, Failure, ProviderSettings,
};
use proptest::prelude::*;
use std::{rc::Rc, time::Duration};
use support::{Harness, chat, listener, provider, request};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const DEADLINE: Duration = Duration::from_secs(10);

fn run_local(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(DEADLINE, future)
                .await
                .expect("input feedback scenario timed out");
        }));
}

fn prompt(words: usize) -> Request {
    let mut message = Message::assistant();
    message.role = "user".into();
    message.text = "hello world ".repeat(words);
    let mut request = request("input-feedback".into());
    request.messages.push(message);
    request
}

fn admission(h: &Harness, record: bool) -> ServiceRef<Admission> {
    let attempts = h.attempts.clone();
    ServiceRef::new(
        h.context
            .publish(Rc::new(Admission(Rc::new(move |_, (attempt, _)| {
                if record {
                    attempts.borrow_mut().push(attempt.ordinal);
                }
                Box::pin(async { Ok(Ok(AuditLink::default())) })
            }))))
            .unwrap(),
    )
    .unwrap()
}

async fn count(h: &Harness, model: &str, request: &Request) -> u64 {
    h.factory
        .count(model.into(), CountingInput::Request(request.clone()))
        .await
        .unwrap()
        .unwrap()
}

async fn open(h: &Harness, model: &str) -> ServiceRef<Model> {
    h.factory
        .open(
            model.into(),
            Bindings {
                admission: admission(h, true),
                attachments: None,
            },
        )
        .await
        .unwrap()
        .unwrap()
}

async fn managed(
    h: &Harness,
    settings: ProviderSettings,
    backend: ServiceRef<Model>,
) -> ServiceRef<Model> {
    let factory = ProviderFactory::new(
        settings,
        magumu_model::settings::descriptor::openai_descriptor(),
        true,
        None,
    )
    .unwrap();
    let factory = ProviderFactoryClient::new(
        h.context.publish(Rc::new(factory)).unwrap(),
        h.context.clone(),
    )
    .unwrap();
    let counter = Counter(Rc::new(|_, _| Box::pin(async { Ok(Ok(1)) })));
    factory
        .bind(
            "generated".into(),
            ProviderBinding {
                backend,
                counter: ServiceRef::new(
                    h.context.publish(Rc::new(counter)).unwrap(),
                )
                .unwrap(),
                admission: admission(h, false),
            },
        )
        .await
        .unwrap()
        .unwrap()
}

// Read the complete body so a successful accept also proves a real send.
async fn reply(listener: &TcpListener, status: u16, body: &str) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut bytes = Vec::new();
    let boundary = loop {
        let mut chunk = [0; 4096];
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0, "request ended before its headers");
        bytes.extend_from_slice(&chunk[..n]);
        assert!(bytes.len() < 65_536, "unexpectedly large request");
        if let Some(index) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = String::from_utf8_lossy(&bytes[..boundary]);
    let length: usize = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse().unwrap())
        })
        .expect("generation request has a content length");
    assert!(length < 65_536, "unexpectedly large request body");
    while bytes.len() - boundary < length {
        let mut chunk = [0; 4096];
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0, "request ended before its body");
        bytes.extend_from_slice(&chunk[..n]);
    }
    let sent: serde_json::Value =
        serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap();
    assert_eq!(sent["model"], "generated");
    assert_eq!(sent["stream"], true);
    let response = format!(
        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\n\
         Content-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    socket.write_all(response.as_bytes()).await.unwrap();
    socket.shutdown().await.unwrap();
}

async fn no_connection(listener: &TcpListener) {
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err(),
        "feedback caused another HTTP attempt",
    );
}

fn assert_feedback(error: CallFailure, actual: usize, limit: usize) {
    assert_eq!(error.code, "ModelHttp");
    let Some(Failure::ModelHttp {
        status, message, ..
    }) = Failure::from_call_failure(&error)
    else {
        panic!("expected the original ModelHttp failure");
    };
    assert_eq!(status, 400);
    assert_eq!(
        InputTokenFeedback::from_http(status, &message),
        Some(InputTokenFeedback { actual, limit }),
    );
}

async fn exercise_feedback(words: usize, excess: usize, wrap: bool) {
    let (endpoint, listener) = listener().await;
    let mut settings = provider(endpoint, false);
    settings.retry.max_attempts = Some(3);
    settings.retry.rules = serde_json::from_value(serde_json::json!([{
        "id": "explicit-400", "http_status": [400], "max_attempts": 3,
    }]))
    .unwrap();
    settings.retry.failover = vec!["other".into()];
    let mut sibling = settings.models[0].clone();
    sibling.name = "sibling".into();
    settings.models.push(sibling);
    let mut other = settings.clone();
    other.name = "other".into();
    other.retry.failover.clear();
    let mut initial = settings.clone();
    initial.retry.failover.clear();
    let mut h = Harness::new(initial).await;
    // Both isolation controls live in the same managed Factory catalog.
    h.factory = FactoryClient::new(
        h.context
            .publish(Rc::new(
                Factory::new(vec![settings.clone(), other], None).unwrap(),
            ))
            .unwrap(),
        h.context.clone(),
    )
    .unwrap();
    let backend = open(&h, "local/generated").await;
    let backend = if wrap {
        managed(&h, settings, backend).await
    } else {
        backend
    };
    h.model = ModelClient::new(backend.object, h.context.clone()).unwrap();
    let large = prompt(words);
    let baseline = count(&h, "local/generated", &large).await;
    let actual = baseline as usize + excess;
    let limit = actual - 1;
    let body = serde_json::json!({"error": {"message": format!(
        "number of input tokens ({actual}) has exceeded \
         max_prompt_tokens ({limit}) limit."
    )}})
    .to_string();
    let (result, ()) =
        tokio::join!(h.generate(large.clone()), reply(&listener, 400, &body),);
    assert_feedback(result.unwrap_err(), actual, limit);
    assert_eq!(*h.attempts.borrow(), [1]);
    no_connection(&listener).await;
    assert_eq!(count(&h, "local/generated", &large).await, actual as u64);
    for identity in ["local/sibling", "other/generated"] {
        assert_eq!(count(&h, identity, &large).await, baseline);
    }

    assert_feedback(
        h.generate(large.clone()).await.unwrap_err(),
        actual,
        limit,
    );
    assert_eq!(*h.attempts.borrow(), [1]);
    no_connection(&listener).await;

    let small = prompt(1);
    assert!(count(&h, "local/generated", &small).await < limit as u64);
    let success = chat("accepted");
    let (result, ()) =
        tokio::join!(h.generate(small), reply(&listener, 200, &success),);
    result.unwrap();
    assert_eq!(*h.attempts.borrow(), [1, 1]);
    assert!(h.events.borrow().iter().any(|event| {
        matches!(event, ModelEvent::Delta(text) if text == "accepted")
    }));
    no_connection(&listener).await;
    assert_eq!(count(&h, "local/generated", &large).await, actual as u64);
    h.close().await;
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3))]

    #[test]
    fn http_feedback_calibrates_factory_and_prevents_replay(
        words in 64usize..192,
        excess in 16usize..128,
    ) {
        run_local(exercise_feedback(words, excess, false));
    }

    #[test]
    fn managed_http_feedback_preserves_model_http_without_replay(
        words in 64usize..192,
        excess in 16usize..128,
    ) {
        run_local(exercise_feedback(words, excess, true));
    }
}

#[test]
fn ordinary_http_400_does_not_calibrate_or_install_a_local_limit() {
    run_local(async {
        let (endpoint, listener) = listener().await;
        let h = Harness::new(provider(endpoint, false)).await;
        let request = prompt(64);
        let baseline = count(&h, "local/generated", &request).await;
        let body = serde_json::json!({"error": {
            "message": "invalid request field", "code": "invalid_request"
        }})
        .to_string();
        let (result, ()) = tokio::join!(
            h.generate(request.clone()),
            reply(&listener, 400, &body),
        );
        let error = result.unwrap_err();
        assert_eq!(error.code, "ModelHttp");
        assert!(matches!(
            Failure::from_call_failure(&error),
            Some(Failure::ModelHttp { status: 400, message, .. })
                if InputTokenFeedback::from_http(400, &message).is_none()
        ));
        assert_eq!(count(&h, "local/generated", &request).await, baseline);
        no_connection(&listener).await;
        let success = chat("accepted");
        let (result, ()) =
            tokio::join!(h.generate(request), reply(&listener, 200, &success),);
        result.unwrap();
        assert_eq!(*h.attempts.borrow(), [1, 1]);
        assert_eq!(count(&h, "local/generated", &prompt(64)).await, baseline);
        no_connection(&listener).await;
        h.close().await;
    });
}

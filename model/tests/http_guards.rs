#[path = "http_guards/priority.rs"]
mod priority;
mod support;
use composition_compat::portable::ServiceRef;
use magumu_agent::execution::{CallFailure, FailureKind};
use magumu_model::network_audit::{Client, Mode, Purpose, Settings};
use magumu_model::service::{Admission, HttpRequest};
use magumu_model::{AuditLink, Failure};
use std::{cell::RefCell, rc::Rc, time::Duration};
use support::{Harness, listener, provider, request};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn admission(h: &Harness) -> ServiceRef<Admission> {
    ServiceRef::new(
        h.context
            .publish(Rc::new(Admission(Rc::new(|_, _| {
                Box::pin(async { Ok(Ok(AuditLink::default())) })
            }))))
            .unwrap(),
    )
    .unwrap()
}
async fn receive(socket: &mut tokio::net::TcpStream) {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0; 4096];
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.windows(4).any(|value| value == b"\r\n\r\n") {
            break;
        }
    }
}
fn head(endpoint: String) -> HttpRequest {
    HttpRequest::Head {
        origins: vec![magumu_model::edge::origin(&endpoint).unwrap()],
        endpoint,
    }
}
fn json(endpoint: String) -> HttpRequest {
    HttpRequest::Json {
        provider: "local".into(),
        endpoint,
        purpose: Purpose::Embedding,
        body: composition_compat::Data::from_json(serde_json::json!({}))
            .unwrap(),
        max_bytes: 4096,
    }
}
#[tokio::test]
async fn required_head_begin_failure_opens_zero_connections() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let occupied = root.path().join("occupied");
            std::fs::write(&occupied, b"occupied").unwrap();
            let (endpoint, server) = listener().await;
            let h = Harness::audited(
                provider(endpoint.clone(), false),
                Some((
                    Settings {
                        mode: Mode::Required,
                        ..Default::default()
                    },
                    occupied,
                )),
            )
            .await;
            let failure = h
                .factory
                .http(head(endpoint), admission(&h), h.control.clone(), None)
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(failure.code, "NetworkAuditBeforeSend");
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(50),
                    server.accept()
                )
                .await
                .is_err()
            );
            h.close().await;
        })
        .await;
}
#[tokio::test]
async fn required_head_success_has_correlated_terminal_audit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (endpoint, server) = listener().await;
            let serving = tokio::task::spawn_local(async move {
                let (mut socket, _) = server.accept().await.unwrap();
                receive(&mut socket).await;
                socket
                    .write_all(
                        b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
            });
            let h = Harness::audited(
                provider(endpoint.clone(), false),
                Some((
                    Settings {
                        mode: Mode::Required,
                        ..Default::default()
                    },
                    root.path().join("audit"),
                )),
            )
            .await;
            let admit = ServiceRef::new(
                h.context
                    .publish(Rc::new(Admission(Rc::new(|_, _| {
                        Box::pin(async {
                            Ok(Ok(AuditLink {
                                session: Some(42),
                                ..Default::default()
                            }))
                        })
                    }))))
                    .unwrap(),
            )
            .unwrap();
            let response = h
                .factory
                .http(head(endpoint), admit, h.control.clone(), None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response.status, 204);
            serving.await.unwrap();
            let page = Client::new(h.app.clone()).page(0, 10).await.unwrap();
            assert_eq!(page.records.len(), 1);
            let record = &page.records[0];
            assert_eq!(record.start.correlation.session, Some(42));
            assert_eq!(
                record.outcome,
                Some(magumu_model::network_audit::Outcome::Completed)
            );
            assert!(record.progress.send_invoked);
            h.close().await;
        })
        .await;
}
#[tokio::test]
async fn http_error_and_transport_with_required_finish_failure_send_once() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for transport_failure in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let audit_root = root.path().join("audit");
                let fail_at = audit_root.clone();
                let (endpoint, server) = listener().await;
                let serving = tokio::task::spawn_local(async move {
                    let (mut socket, _) = server.accept().await.unwrap();
                    receive(&mut socket).await;
                    assert!(fail_at.join("1.json").is_file());
                    std::fs::create_dir(fail_at.join("record.tmp")).unwrap();
                    if !transport_failure {
                        socket.write_all(concat!(
                    "HTTP/1.1 503 Busy\r\nContent-Length: 2\r\n",
                    "Connection: close\r\n\r\n{}",
                ).as_bytes()).await.unwrap();
                    }
                    drop(socket);
                    assert!(
                        tokio::time::timeout(
                            Duration::from_millis(100),
                            server.accept()
                        )
                        .await
                        .is_err()
                    );
                });
                let h = Harness::audited(
                    provider(endpoint, false),
                    Some((
                        Settings {
                            mode: Mode::Required,
                            ..Default::default()
                        },
                        audit_root,
                    )),
                )
                .await;
                let error = h
                    .generate(request("finish-fault".into()))
                    .await
                    .unwrap_err();
                assert_eq!(error.code, "NetworkAuditAfterSend");
                assert_eq!(*h.attempts.borrow(), [1]);
                serving.await.unwrap();
                h.close().await;
            }
        })
        .await;
}
#[tokio::test]
async fn extension_preserves_connect_headers_and_idle_timeout_phases() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for phase in ["connect", "response_headers", "response_body"] {
                let (mut endpoint, server) = listener().await;
                if phase == "connect" {
                    endpoint = endpoint.replacen("http:", "https:", 1);
                }
                let serving = tokio::task::spawn_local(async move {
                    let (mut socket, _) = server.accept().await.unwrap();
                    if phase != "connect" {
                        receive(&mut socket).await;
                    }
                    if phase == "response_body" {
                        socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nx",
                            )
                            .await
                            .unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                });
                let mut settings = provider(endpoint.clone(), false);
                settings.timeouts.connect_ms =
                    Some(if phase == "connect" { 10 } else { 500 });
                settings.timeouts.response_headers_ms =
                    (phase == "response_headers").then_some(10);
                settings.timeouts.read_idle_ms = Some(10);
                let h = Harness::new(settings).await;
                let failure = h
                    .factory
                    .http(
                        json(endpoint),
                        admission(&h),
                        h.control.clone(),
                        None,
                    )
                    .await
                    .unwrap()
                    .unwrap_err();
                assert!(matches!(&failure.kind,
                FailureKind::Timeout { phase: actual } if actual == phase));
                assert!(matches!(
                    Failure::from_call_failure(&failure),
                    Some(Failure::ModelTimeout { timeout_ms: 10, .. })
                ));
                serving.await.unwrap();
                h.close().await;
            }
        })
        .await;
}
#[tokio::test]
async fn extension_read_idle_resets_for_each_chunk() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (endpoint, server) = listener().await;
            let serving = tokio::task::spawn_local(async move {
                let (mut socket, _) = server.accept().await.unwrap();
                receive(&mut socket).await;
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n")
                    .await
                    .unwrap();
                for _ in 0..8 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    socket.write_all(b"x").await.unwrap();
                }
            });
            let mut settings = provider(endpoint.clone(), false);
            settings.timeouts.read_idle_ms = Some(100);
            let h = Harness::new(settings).await;
            let response = h
                .factory
                .http(json(endpoint), admission(&h), h.control.clone(), None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response.body.0, b"xxxxxxxx");
            serving.await.unwrap();
            h.close().await;
        })
        .await;
}
#[tokio::test]
async fn discovery_rechecks_each_page_and_revocation_blocks_second_connection()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let (endpoint, server) = listener().await;
            let serving = tokio::task::spawn_local(async move {
                let (mut socket, _) = server.accept().await.unwrap();
                receive(&mut socket).await;
                let body = r#"{"data":[{"id":"one"}],"next_page":"/page2"}"#;
                socket.write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{}\r\n{body}",
                body.len(), "Connection: close\r\n",
            ).as_bytes()).await.unwrap();
                drop(socket);
                assert!(
                    tokio::time::timeout(
                        Duration::from_millis(100),
                        server.accept()
                    )
                    .await
                    .is_err()
                );
            });
            let mut settings = provider(endpoint.clone(), false);
            settings.discovery =
                Some(magumu_model::discovery::DiscoverySettings {
                    endpoint,
                    ..Default::default()
                });
            let h = Harness::new(settings).await;
            let captured = Rc::new(RefCell::new(Vec::new()));
            let calls = captured.clone();
            let admit = ServiceRef::new(
                h.context
                    .publish(Rc::new(Admission(Rc::new(
                        move |_, (attempt, _)| {
                            calls.borrow_mut().push(attempt.clone());
                            let allowed = calls.borrow().len() == 1;
                            Box::pin(async move {
                                Ok(if allowed {
                                    Ok(AuditLink::default())
                                } else {
                                    Err(CallFailure::kernel(
                                        FailureKind::Provider,
                                        "revoked",
                                        "revoked",
                                    ))
                                })
                            })
                        },
                    ))))
                    .unwrap(),
            )
            .unwrap();
            let error = h
                .factory
                .discover("local".into(), admit, h.control.clone(), 3)
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(error.code, "revoked");
            {
                let calls = captured.borrow();
                assert_eq!(calls.len(), 2);
                assert!(calls[0].request.ends_with("/page/1"));
                assert!(calls[1].request.ends_with("/page/2"));
                assert!(calls.iter().all(|call| call.ordinal == 3));
            }
            serving.await.unwrap();
            h.close().await;
        })
        .await;
}

mod support;
use composition_compat::portable::ServiceRef;
use magumu_model::network_audit::{Client, Mode, RetryDecision, Settings};
use magumu_model::service::{Admission, HttpRequest};
use magumu_model::{AuditLink, Failure};
use std::rc::Rc;
use support::{Harness, listener, provider};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn retry_audit_write_failure_is_required_barrier_and_best_effort_gap() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in [Mode::Required, Mode::BestEffort] {
                let root = tempfile::tempdir().unwrap();
                let audit_root = root.path().join("audit");
                let (endpoint, listener) = listener().await;
                let server = tokio::task::spawn_local(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut bytes = Vec::new();
                    while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                        let mut chunk = [0; 1024];
                        let n = socket.read(&mut chunk).await.unwrap();
                        assert!(n > 0);
                        bytes.extend_from_slice(&chunk[..n]);
                    }
                    socket
                        .write_all(
                            concat!(
                                "HTTP/1.1 204 No Content\r\n",
                                "Connection: close\r\n\r\n",
                            )
                            .as_bytes(),
                        )
                        .await
                        .unwrap();
                });
                let h = Harness::audited(
                    provider(endpoint.clone(), false),
                    Some((
                        Settings {
                            mode,
                            ..Default::default()
                        },
                        audit_root.clone(),
                    )),
                )
                .await;
                let admit = ServiceRef::new(
                    h.context
                        .publish(Rc::new(Admission(Rc::new(|_, _| {
                            Box::pin(async { Ok(Ok(AuditLink::default())) })
                        }))))
                        .unwrap(),
                )
                .unwrap();
                h.factory
                    .http(
                        HttpRequest::Head {
                            origins: vec![
                                magumu_model::edge::origin(&endpoint).unwrap(),
                            ],
                            endpoint,
                        },
                        admit,
                        h.control.clone(),
                        None,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                server.await.unwrap();
                let client = Client::new(h.app.clone());
                let page = client.page(0, 10).await.unwrap();
                assert_eq!(page.records.len(), 1);
                assert!(page.records[0].finished_ms.is_some());
                std::fs::create_dir(audit_root.join("record.tmp")).unwrap();
                let result = client
                    .retry(
                        &page.records[0].start.correlation,
                        RetryDecision {
                            scheduled: true,
                            published: false,
                            delay_ms: 1,
                        },
                    )
                    .await;
                if mode == Mode::Required {
                    assert_eq!(result, Err(Failure::NetworkAuditAfterSend));
                } else {
                    assert_eq!(result, Ok(()));
                    let page = client.page(0, 10).await.unwrap();
                    assert!(page.gaps > 0);
                }
                h.close().await;
            }
        })
        .await;
}

use super::*;

#[tokio::test]
async fn finish_failure_dominates_cancel_and_observer_rejection() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for rejection in ["cancel", "observer", "observer_compat"] {
                let root = tempfile::tempdir().unwrap();
                let audit_root = root.path().join("audit");
                let (endpoint, listener) = listener().await;
                let mut h = Harness::audited(
                    provider(endpoint, false),
                    Some((
                        Settings {
                            mode: Mode::Required,
                            ..Default::default()
                        },
                        audit_root.clone(),
                    )),
                )
                .await;
                if rejection != "cancel" {
                    let observer = magumu_agent::interfaces::Observer(Rc::new(
                        move |_, _| {
                            Box::pin(async move {
                                if rejection == "observer_compat" {
                                    return Err(
                                        composition_compat::Error::Closed,
                                    );
                                }
                                Ok(Err(CallFailure::kernel(
                                    FailureKind::Provider,
                                    "observer_refused",
                                    "observer refused",
                                )))
                            })
                        },
                    ));
                    h.observer = ServiceRef::new(
                        h.context.publish(Rc::new(observer)).unwrap(),
                    )
                    .unwrap();
                }
                let cancel = h.signal.cancel.clone();
                let serving =
                    tokio::task::spawn_local(async move {
                        let (mut socket, _) = listener.accept().await.unwrap();
                        receive(&mut socket).await;
                        assert!(audit_root.join("1.json").is_file());
                        std::fs::create_dir(audit_root.join("record.tmp"))
                            .unwrap();
                        socket.write_all(concat!(
                    "HTTP/1.1 200 OK\r\nContent-Length: 10000\r\n",
                    "Connection: close\r\n\r\n",
                ).as_bytes()).await.unwrap();
                        if rejection == "cancel" {
                            cancel.cancel();
                        } else {
                            socket
                                .write_all(
                                    concat!(
                                        "data: {\"choices\":[{\"delta\":",
                                        "{\"content\":\"partial\"}}]}\n\n",
                                    )
                                    .as_bytes(),
                                )
                                .await
                                .unwrap();
                        }
                        let mut end = [0; 1];
                        assert_eq!(
                            tokio::time::timeout(
                                Duration::from_secs(2),
                                socket.read(&mut end)
                            )
                            .await
                            .unwrap()
                            .unwrap(),
                            0
                        );
                        assert!(
                            tokio::time::timeout(
                                Duration::from_millis(50),
                                listener.accept()
                            )
                            .await
                            .is_err()
                        );
                    });
                let error = h
                    .generate(request(format!("combined-{rejection}")))
                    .await
                    .unwrap_err();
                assert_eq!(error.code, "NetworkAuditAfterSend", "{rejection}");
                assert_eq!(*h.attempts.borrow(), [1]);
                serving.await.unwrap();
                h.close().await;
            }
        })
        .await;
}

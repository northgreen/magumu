//! 真实凭据命令取消在受管返回前回收，HTTP连接保持零发送。
#![cfg(target_os = "linux")]
mod support;
use magumu_agent::FailureKind;
use magumu_model::credentials::{CredentialCommand, CredentialSource};
use support::*;

#[tokio::test]
async fn cancellation_reaps_argv_before_model_and_discovery_return() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for discover in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let marker = root.path().join("pid");
                let (endpoint, listener) = listener().await;
                let mut settings = provider(endpoint.clone(), false);
                settings.api_key =
                    Some(CredentialSource::Command(CredentialCommand {
                        argv: vec![
                            "python3".into(),
                            "-c".into(),
                            concat!(
                                "import os,pathlib,sys,time; ",
                                "pathlib.Path(sys.argv[1]).write_text(",
                                "str(os.getpid())); time.sleep(30)",
                            )
                            .into(),
                            marker.to_string_lossy().into_owned(),
                        ],
                        timeout_ms: 3000,
                    }));
                settings.discovery =
                    Some(magumu_model::discovery::DiscoverySettings {
                        endpoint,
                        ..Default::default()
                    });
                let harness = Harness::new(settings).await;
                let work = async {
                    if discover {
                        let attempts = harness.attempts.clone();
                        let admission = magumu_model::service::Admission(
                            std::rc::Rc::new(move |_, (attempt, _)| {
                                attempts.borrow_mut().push(attempt.ordinal);
                                Box::pin(async {
                                    Ok(Ok(magumu_model::AuditLink::default()))
                                })
                            }),
                        );
                        let admission =
                            composition_compat::portable::ServiceRef::new(
                                harness
                                    .context
                                    .publish(std::rc::Rc::new(admission))
                                    .unwrap(),
                            )
                            .unwrap();
                        harness
                            .factory
                            .discover(
                                "local".into(),
                                admission,
                                harness.control.clone(),
                                1,
                            )
                            .await
                            .unwrap()
                            .map(|_| ())
                    } else {
                        harness
                            .generate(request(
                                root.path().display().to_string(),
                            ))
                            .await
                    }
                };
                let stopper = async {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        async {
                            while !marker.exists() {
                                tokio::time::sleep(
                                    std::time::Duration::from_millis(5),
                                )
                                .await;
                            }
                        },
                    )
                    .await
                    .unwrap();
                    harness.signal.cancel.cancel();
                };
                let (result, ()) = tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    async { tokio::join!(work, stopper) },
                )
                .await
                .unwrap();
                assert_eq!(result.unwrap_err().kind, FailureKind::Cancelled);
                let pid = std::fs::read_to_string(&marker).unwrap();
                assert!(
                    std::fs::read_to_string(format!("/proc/{pid}/stat"))
                        .is_err()
                );
                assert!(
                    tokio::time::timeout(
                        std::time::Duration::from_millis(20),
                        listener.accept(),
                    )
                    .await
                    .is_err()
                );
                harness.close().await;
            }
        })
        .await;
}

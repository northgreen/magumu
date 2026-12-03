#[path = "../../tests/support/mod.rs"]
mod support;
use super::*;
use std::{cell::Cell, time::Duration};
use support::{Harness, listener, provider, request};

thread_local! {
    pub(super) static BEGIN_OUTER_FAILURE: Cell<bool> = const {
        Cell::new(false)
    };
}

#[tokio::test]
async fn begin_outer_failure_preserves_mode_and_connection_count() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in [Mode::Required, Mode::BestEffort] {
                let root = tempfile::tempdir().unwrap();
                let (endpoint, listener) = listener().await;
                let h = Harness::audited(
                    provider(endpoint, false),
                    Some((
                        Settings {
                            mode,
                            ..Default::default()
                        },
                        root.path().join("audit"),
                    )),
                )
                .await;
                let server = tokio::task::spawn_local(async move {
                    if mode == Mode::Required {
                        assert!(
                            tokio::time::timeout(
                                Duration::from_millis(100),
                                listener.accept()
                            )
                            .await
                            .is_err()
                        );
                        return 0;
                    }
                    let requests = support::serve(
                        listener,
                        vec![support::Reply {
                            status: 200,
                            body: support::chat("accepted"),
                            missing: 0,
                        }],
                    )
                    .await;
                    requests.len()
                });
                BEGIN_OUTER_FAILURE.set(true);
                let result = h.generate(request("outer-begin".into())).await;
                if mode == Mode::Required {
                    assert_eq!(
                        result.unwrap_err().code,
                        "NetworkAuditBeforeSend"
                    );
                    assert_eq!(server.await.unwrap(), 0);
                } else {
                    result.unwrap();
                    assert_eq!(server.await.unwrap(), 1);
                    let page =
                        Client::new(h.app.clone()).page(0, 10).await.unwrap();
                    assert!(page.gaps > 0);
                }
                assert!(!BEGIN_OUTER_FAILURE.get());
                assert_eq!(*h.attempts.borrow(), [1]);
                h.close().await;
            }
        })
        .await;
}

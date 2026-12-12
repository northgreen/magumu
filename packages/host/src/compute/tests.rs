//! 局部 tracing 捕获核对申报预算、等待和真实任务排空。
use super::*;
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::future::Future;
use std::task::Poll;
use std::time::Duration;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Observation {
    name: &'static str,
    fields: BTreeMap<String, u64>,
}

impl Visit for Observation {
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields.insert(field.name().into(), value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            assert_eq!(format!("{value:?}"), self.name);
            return;
        }
        panic!("unexpected nonnumeric field {}: {value:?}", field.name());
    }
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Observation>>>);

impl Capture {
    fn named(&self, name: &str) -> Vec<Observation> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event.name == name)
            .cloned()
            .collect()
    }
}

impl Subscriber for Capture {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == module_path!().trim_end_matches("::tests")
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut observation = Observation {
            name: event.metadata().name(),
            fields: BTreeMap::new(),
        };
        event.record(&mut observation);
        self.0.lock().unwrap().push(observation);
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn rejection_reports_actual_payload_and_sixteen_mib_limit() {
    let capture = Capture::default();
    tracing::subscriber::with_default(capture.clone(), || {
        runtime().block_on(async {
            let limit = 16 * 1024 * 1024;
            let pool = ComputePool::new(1, 1, 1, limit).unwrap();
            assert!(matches!(
                pool.run(limit + 1, || panic!("rejected work ran")).await,
                Err(Error::PayloadTooLarge)
            ));
            assert_eq!(pool.status(), ComputeStatus::default());
            assert_eq!(pool.0.bytes.available_permits(), limit);
            pool.close().await.unwrap();
        });
    });
    assert_eq!(
        capture.named("compute_payload_rejected"),
        vec![Observation {
            name: "compute_payload_rejected",
            fields: BTreeMap::from([
                ("payload_bytes".into(), 16 * 1024 * 1024 + 1),
                ("limit_bytes".into(), 16 * 1024 * 1024),
            ]),
        }]
    );
    assert!(capture.named("compute_waiting").is_empty());
    assert!(capture.named("compute_accepted").is_empty());
}

#[test]
fn panicked_work_records_release_and_keeps_typed_error() {
    let capture = Capture::default();
    tracing::subscriber::with_default(capture.clone(), || {
        runtime().block_on(async {
            let pool = ComputePool::new(1, 1, 1, 16).unwrap();
            assert!(matches!(
                pool.run(16, || panic!("compute panic injection")).await,
                Err(Error::Panicked(_))
            ));
            assert_eq!(pool.0.bytes.available_permits(), 16);
            pool.close().await.unwrap();
        });
    });
    let completed = capture.named("compute_completed");
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].fields["active"], 0);
    assert_eq!(completed[0].fields["active_payload_bytes"], 0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn declared_budget_is_released_after_real_completion(
        limit in 1usize..4096,
        fraction in 0usize..=100,
    ) {
        let payload = limit * fraction / 100;
        let capture = Capture::default();
        tracing::subscriber::with_default(capture.clone(), || {
            runtime().block_on(async {
                let pool = ComputePool::new(1, 1, 1, limit).unwrap();
                assert_eq!(pool.run(payload, || 7).await.unwrap(), 7);
                assert_eq!(pool.run(limit, || 9).await.unwrap(), 9);
                assert!(matches!(
                    pool.run(limit + 1, || ()).await,
                    Err(Error::PayloadTooLarge)
                ));
                assert_eq!(pool.0.bytes.available_permits(), limit);
                assert_eq!(pool.status().active, 0);
                pool.close().await.unwrap();
            });
        });
        let accepted = capture.named("compute_accepted");
        prop_assert_eq!(accepted.len(), 2);
        prop_assert_eq!(accepted[0].fields["payload_bytes"], payload as u64);
        prop_assert_eq!(
            accepted[0].fields["active_payload_bytes"], payload as u64
        );
        prop_assert_eq!(accepted[1].fields["peak_payload_bytes"], limit as u64);
        prop_assert!(accepted[1].fields.contains_key("wait_micros"));
        let completed = capture.named("compute_completed");
        prop_assert_eq!(completed.len(), 2);
        for event in completed {
            prop_assert_eq!(event.fields["active_payload_bytes"], 0);
            prop_assert_eq!(event.fields["active"], 0);
        }
    }

    #[test]
    fn concurrent_peak_matches_combined_declared_budget(
        limit in 1usize..4096,
        fraction in 0usize..=100,
    ) {
        let capture = Capture::default();
        tracing::subscriber::with_default(capture.clone(), || {
            runtime().block_on(concurrent_work(limit, limit * fraction / 100));
        });
        let accepted = capture.named("compute_accepted");
        prop_assert_eq!(accepted.len(), 2);
        prop_assert_eq!(accepted[1].fields["active"], 2);
        prop_assert_eq!(
            accepted[1].fields["active_payload_bytes"], limit as u64
        );
        prop_assert_eq!(accepted[1].fields["peak_payload_bytes"], limit as u64);
        let completed = capture.named("compute_completed");
        prop_assert_eq!(completed.len(), 2);
        prop_assert_eq!(completed[1].fields["active_payload_bytes"], 0);
        prop_assert_eq!(
            completed[1].fields["peak_payload_bytes"], limit as u64
        );
    }
}

async fn concurrent_work(limit: usize, first_bytes: usize) {
    let pool = ComputePool::new(2, 2, 2, limit).unwrap();
    let mut observers = Vec::new();
    let mut releases = Vec::new();
    for bytes in [first_bytes, limit - first_bytes] {
        let (release, blocked) = std::sync::mpsc::channel();
        let (started, observed) = tokio::sync::oneshot::channel();
        let mut observer = Box::pin(pool.run(bytes, move || {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        std::future::poll_fn(|cx| {
            assert!(observer.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        tokio::time::timeout(Duration::from_secs(5), observed)
            .await
            .unwrap()
            .unwrap();
        observers.push(observer);
        releases.push(release);
    }
    assert_eq!(pool.0.bytes.available_permits(), 0);
    for release in releases {
        release.send(()).unwrap();
    }
    for observer in observers {
        observer.await.unwrap();
    }
    assert_eq!(pool.0.bytes.available_permits(), limit);
    pool.close().await.unwrap();
}

#[test]
fn cancelled_observer_keeps_bytes_until_work_drains() {
    let capture = Capture::default();
    tracing::subscriber::with_default(capture.clone(), || {
        runtime().block_on(cancel_and_drain(&capture));
    });
    let completed = capture.named("compute_completed");
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].fields["payload_bytes"], 32);
    assert_eq!(completed[0].fields["active_payload_bytes"], 0);
    assert_eq!(completed[0].fields["peak_payload_bytes"], 32);
    assert_eq!(completed[0].fields["active"], 0);
}

async fn cancel_and_drain(capture: &Capture) {
    let pool = ComputePool::new(1, 1, 1, 32).unwrap();
    let (release, blocked) = std::sync::mpsc::channel();
    let (started, observed) = tokio::sync::oneshot::channel();
    let mut observer = Box::pin(pool.run(32, move || {
        started.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
    }));
    std::future::poll_fn(|cx| {
        assert!(observer.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), observed)
        .await
        .unwrap()
        .unwrap();
    drop(observer);
    assert_eq!(pool.status().active, 1);
    assert_eq!(pool.0.bytes.available_permits(), 0);
    assert!(capture.named("compute_completed").is_empty());

    let mut waiting = Box::pin(pool.run(1, || ()));
    std::future::poll_fn(|cx| {
        assert!(waiting.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert_eq!(pool.status().waiting, 1);
    assert_eq!(capture.named("compute_waiting").len(), 2);
    drop(waiting);
    assert_eq!(pool.status().waiting, 0);
    let cancelled = capture.named("compute_wait_cancelled");
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0].fields["waiting"], 0);
    assert_eq!(cancelled[0].fields["active"], 1);
    assert!(cancelled[0].fields.contains_key("wait_micros"));

    let mut close = Box::pin(pool.close());
    std::future::poll_fn(|cx| {
        assert!(close.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert!(capture.named("compute_completed").is_empty());
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), close)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pool.status().active, 0);
    assert_eq!(pool.0.bytes.available_permits(), 32);
    assert_eq!(pool.0.slots.available_permits(), 1);
    assert_eq!(pool.0.cpu.available_permits(), 1);
}

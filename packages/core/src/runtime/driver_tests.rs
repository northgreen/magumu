//! Owner局部推进与原完整固定点的有界差分；图变化保留原调度器。
use super::*;
use crate::{Component, ComponentSpec, Key, Step, View, fiber::Fiber};
use proptest::prelude::*;
use std::sync::Arc;

#[tokio::test]
async fn closing_domain_returns_queued_driver_without_polling_the_pump() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            let domain = crate::PublicationDomain::install_local();
            let driver = fixture(&[Key::unique("queued")], &[0]);
            let before = driver.state.snapshot();
            let mut submission =
                Box::pin(driver.submit(domain.domain(), 0, vec![]));
            let mut context = Context::from_waker(Waker::noop());
            assert!(submission.as_mut().poll(&mut context).is_pending());
            drop(domain);
            // Drop同步释放排队提交，LocalSet无需再poll就能取回完整Driver。
            let Poll::Ready((mut driver, result)) =
                submission.as_mut().poll(&mut context)
            else {
                panic!("closed domain retained queued coordinator");
            };
            assert_eq!(result.unwrap_err(), Error::InvalidDiscoveryBatch);
            assert_eq!(driver.state.snapshot(), before);
            let (reply, mut response) = tokio::sync::oneshot::channel();
            driver.command(Command::DiscoveryRevision(reply));
            assert_eq!(
                response.try_recv().unwrap().unwrap(),
                driver.state.revision
            );
        })
        .await;
}

struct Never;
impl Activation for Never {
    fn next(
        &mut self,
        _: crate::Context,
    ) -> crate::BoxFuture<'_, Result<Step>> {
        Box::pin(async { panic!("stable graph must not activate") })
    }
}
fn fixture(keys: &[Key<usize>], edges: &[u16]) -> Driver {
    let (tx, _) = mpsc::unbounded_channel();
    let (changes, _) = tokio::sync::watch::channel(0);
    let (lifecycle, _) = tokio::sync::watch::channel(0);
    let runtime = Runtime {
        tx,
        local: true,
        changes,
        lifecycle,
    };
    let (events, _) = mpsc::unbounded_channel();
    let mut driver = Driver {
        state: State::default(),
        runtime,
        events,
        continuations: BTreeMap::new(),
        waiters: vec![],
        shutdown: vec![],
        next_effect: 0,
        discovery: (0, vec![]),
        lifecycle: BTreeMap::new(),
        metrics: Some(Metrics::default()),
    };
    for (index, key) in keys.iter().enumerate() {
        let id = FiberId(index as u64 + 1);
        let mut spec = ComponentSpec::new().provide(*key);
        for (other, dependency) in keys.iter().enumerate().take(index) {
            if edges[index] & (1 << other) != 0 {
                spec = spec.inject(*dependency);
            }
        }
        let mut fiber = Fiber::new(
            Component::new("stable", spec, || Never),
            None,
            View::default(),
        );
        fiber.state = FiberState::Active;
        fiber.epoch = 1;
        let slot = crate::coeffect::Slot(key.erased(), Default::default());
        fiber.bindings.insert(slot, Arc::new(index));
        driver.state.reservations.insert(slot, id);
        driver.state.fibers.insert(id, fiber);
        let committed = driver.state.resolve(id).unwrap();
        let target = driver.state.target(id);
        let fiber = driver.state.fibers.get_mut(&id).unwrap();
        fiber.target = target;
        fiber.committed = committed;
    }
    driver.publish_discovery();
    driver.publish_lifecycle();
    driver.metrics = Some(Metrics::default());
    driver
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn owner_count_changes_match_full_fixed_point(
        edges in prop::collection::vec(any::<u16>(), 16),
        operations in prop::collection::vec((0usize..16, 0usize..8), 1..256),
    ) {
        let keys = (0..16).map(|_| Key::<usize>::unique("differential"))
            .collect::<Vec<_>>();
        let mut local = fixture(&keys, &edges);
        let mut reference = fixture(&keys, &edges);
        for (owner, calls) in operations {
            let id = FiberId(owner as u64 + 1);
            local.state.fibers.get_mut(&id).unwrap().calls = calls;
            reference.state.fibers.get_mut(&id).unwrap().calls = calls;
            local.drive(Work::Owner(id));
            reference.drive(Work::Graph);
            prop_assert_eq!(local.state.snapshot(), reference.state.snapshot());
            prop_assert!(local.lifecycle == reference.lifecycle);
            prop_assert!(local.discovery == reference.discovery);
        }
        prop_assert_eq!(local.metrics.as_ref().unwrap().scanned, 0);
        prop_assert!(reference.metrics.as_ref().unwrap().scanned >= 16);
    }
}
#[test]
fn non_active_or_retired_owner_keeps_full_graph_path() {
    for state in [
        FiberState::Loading,
        FiberState::Unloading,
        FiberState::Faulted,
        FiberState::Failed,
    ] {
        let key = Key::<usize>::unique("transition");
        let mut driver = fixture(&[key], &[0]);
        let fiber = driver.state.fibers.get_mut(&FiberId(1)).unwrap();
        fiber.state = state;
        fiber.busy = true;
        driver.drive(Work::Owner(FiberId(1)));
        assert!(driver.metrics.as_ref().unwrap().scanned > 0);
    }
    let key = Key::<usize>::unique("retired");
    let mut driver = fixture(&[key], &[0]);
    let fiber = driver.state.fibers.get_mut(&FiberId(1)).unwrap();
    fiber.retired = true;
    fiber.busy = true;
    driver.drive(Work::Owner(FiberId(1)));
    assert_eq!(
        driver.state.fibers[&FiberId(1)].state,
        FiberState::Unloading
    );
    assert!(driver.metrics.as_ref().unwrap().scanned > 0);
}

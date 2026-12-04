//! 票据的受理、取消及关闭线性点守恒。
use super::*;
use proptest::prelude::*;
use std::{
    future::{Future, poll_fn},
    sync::Barrier,
    task::Poll,
};

#[tokio::test]
async fn stop_cancels_unaccepted_waiters_and_keeps_accepted_tickets() {
    let ingress = Ingress::default();
    let admission = Admission::new(1, 1, 128);
    let accepted = ingress
        .reserve(Some(&admission), 128, Source::Root)
        .await
        .unwrap();
    let mut waiting =
        Box::pin(ingress.reserve(Some(&admission), 128, Source::Root));
    assert!(
        poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    ingress.stop_roots();
    assert!(matches!(waiting.await, Err(Error::Closed)));
    assert!(matches!(ingress.finish(0), Err(Error::ResidualEffects(1))));
    let nested = ingress.reserve(None, 0, Source::Cleanup).await.unwrap();
    assert_eq!(ingress.pending(), 2);
    drop(nested);
    drop(accepted);
    ingress.finish(0).unwrap();
    assert!(matches!(
        ingress.reserve(None, 0, Source::Cleanup).await,
        Err(Error::Closed)
    ));
}
#[test]
fn thread_race_closing_never_outpaces_an_accepted_ticket() {
    for _ in 0..24 {
        let ingress = Ingress::default();
        let other = ingress.clone();
        let barrier = Arc::new(Barrier::new(2));
        let ready = barrier.clone();
        let worker = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            ready.wait();
            runtime.block_on(other.reserve(None, 0, Source::Root))
        });
        barrier.wait();
        ingress.stop_roots();
        let closed = ingress.finish(0);
        match worker.join().unwrap() {
            Ok(accepted) => {
                assert!(matches!(closed, Err(Error::ResidualEffects(1))));
                drop(accepted);
                ingress.finish(0).unwrap();
            }
            Err(Error::Closed) => closed.unwrap(),
            Err(error) => panic!("unexpected admission error: {error}"),
        }
        assert_eq!(ingress.pending(), 0);
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn cancelled_reservations_return_pending_count(count in 0usize..32, early_drop in 0usize..32) {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let ingress = Ingress::default();
            let mut accepted = Vec::new();
            for _ in 0..count { accepted.push(ingress.reserve(None, 0, Source::Root).await.unwrap()); }
            for _ in 0..early_drop.min(count) { accepted.pop(); }
            ingress.stop_roots();
            assert_eq!(ingress.pending(), accepted.len());
            if accepted.is_empty() { ingress.finish(0).unwrap(); }
            else { assert!(matches!(ingress.finish(0), Err(Error::ResidualEffects(n)) if n == accepted.len())); }
            drop(accepted);
            ingress.finish(0).unwrap();
        });
    }
}

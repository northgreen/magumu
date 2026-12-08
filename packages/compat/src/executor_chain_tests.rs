//! 私有延续生命周期保持祖先域活性，普通future/闭包派生没有隐式续链。
use super::*;

async fn counted_checkpoint(pending: &std::cell::Cell<usize>) {
    let mut checkpoint = std::pin::pin!(CallChain::checkpoint());
    std::future::poll_fn(|cx| {
        let result = checkpoint.as_mut().poll(cx);
        if result.is_pending() {
            pending.set(pending.get() + 1);
        }
        result
    })
    .await;
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn nested_spawn_shares_budget_and_independent_roots_start_fresh(
        counts in proptest::collection::vec(1usize..100, 1..16),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let active = Arc::new(AtomicUsize::new(0));
            let pending = std::rc::Rc::new(std::cell::Cell::new(0));
            let total = counts.iter().sum::<usize>();
            let activity = Activity::start(active.clone());
            CallChain::scope(None, activity.clone(), async {
                for count in counts {
                    let parent = CallChain::capture();
                    let activity = activity.clone();
                    let pending = pending.clone();
                    tokio::task::spawn_local(CallChain::scope(
                        parent, activity, async move {
                            for _ in 0..count {
                                counted_checkpoint(&pending).await;
                            }
                        },
                    )).await.unwrap();
                }
            }).await;
            assert_eq!(pending.get(), total / 64);
            CallChain::scope(None, activity.clone(), async {
                for _ in 0..63 {
                    counted_checkpoint(&pending).await;
                }
            }).await;
            assert_eq!(pending.get(), total / 64);
            drop(activity);
            assert_eq!(active.load(Ordering::Acquire), 0);
        }));
    }
}

#[tokio::test]
async fn immediate_checkpoints_allow_heartbeat_and_cancellation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let cancelled = std::rc::Rc::new(std::cell::Cell::new(false));
            let signal = cancelled.clone();
            let heartbeat = tokio::task::spawn_local(async move {
                signal.set(true);
            });
            let active = Arc::new(AtomicUsize::new(0));
            CallChain::scope(None, Activity::start(active.clone()), async {
                let mut operations = 0;
                while !cancelled.get() {
                    CallChain::checkpoint().await;
                    operations += 1;
                    assert!(operations <= 128);
                }
            })
            .await;
            heartbeat.await.unwrap();
            assert_eq!(active.load(Ordering::Acquire), 0);
        })
        .await;
}

#[tokio::test]
async fn child_token_keeps_every_ancestor_activity_alive_until_last_drop() {
    let a = Arc::new(AtomicUsize::new(0));
    let b = Arc::new(AtomicUsize::new(0));
    let a_activity = Activity::start(a.clone());
    let source = CallChain::scope(None, a_activity.clone(), async {
        Source::capture(false)
    })
    .await;
    drop(a_activity);
    let Source::Continuation(parent) = source else {
        panic!("accepted scope missing token")
    };
    assert_eq!(a.load(Ordering::Acquire), 1);
    let b_activity = Activity::start(b.clone());
    let child = CallChain::scope(Some(parent), b_activity.clone(), async {
        Source::capture(false)
    })
    .await;
    drop(b_activity);
    assert_eq!(a.load(Ordering::Acquire), 1);
    assert_eq!(b.load(Ordering::Acquire), 1);
    assert!(matches!(Source::capture(false), Source::Root));
    drop(child);
    assert_eq!(a.load(Ordering::Acquire), 0);
    assert_eq!(b.load(Ordering::Acquire), 0);
}
#[tokio::test]
async fn unpolled_future_created_in_scope_is_a_root_when_polled_outside() {
    let count = Arc::new(AtomicUsize::new(0));
    let activity = Activity::start(count.clone());
    let mut deferred = None;
    CallChain::scope(None, activity.clone(), async {
        deferred = Some(async { Source::capture(false) });
    })
    .await;
    drop(activity);
    assert_eq!(count.load(Ordering::Acquire), 0);
    assert!(matches!(deferred.unwrap().await, Source::Root));
}

//! 私有延续生命周期保持祖先域活性，普通future/闭包派生没有隐式续链。
use super::*;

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

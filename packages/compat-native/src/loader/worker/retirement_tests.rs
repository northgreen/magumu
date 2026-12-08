//! 进程退出竞态回归：确认实际完成、取消续等及异常收据边界。
use super::*;

fn retire() -> oneshot::Sender<()> {
    let (sender, receiver) = oneshot::channel();
    drop(Retirement(Some(receiver)));
    sender
}

async fn assert_pending<F: Future>(mut future: Pin<&mut F>) {
    std::future::poll_fn(|context| {
        assert!(future.as_mut().poll(context).is_pending());
        Poll::Ready(())
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_wait_retains_every_retirement_receipt() {
    let first = retire();
    let second = retire();
    {
        let mut waiting = Box::pin(finish_retired());
        assert_pending(waiting.as_mut()).await;
        first.send(()).unwrap();
        assert_pending(waiting.as_mut()).await;
    }
    second.send(()).unwrap();
    finish_retired().await.unwrap();
    finish_retired().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn live_owner_is_excluded_until_its_last_lease_is_released() {
    let (sender, receiver) = oneshot::channel();
    let owner = Retirement(Some(receiver));
    finish_retired().await.unwrap();
    drop(owner);
    let mut waiting = Box::pin(finish_retired());
    assert_pending(waiting.as_mut()).await;
    sender.send(()).unwrap();
    waiting.await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn failed_receipt_waits_for_other_workers_before_reporting_error() {
    drop(retire());
    let remaining = retire();
    let mut waiting = Box::pin(finish_retired());
    assert_pending(waiting.as_mut()).await;
    remaining.send(()).unwrap();
    assert!(matches!(waiting.await, Err(Error::NativeProtocol(_))));
    finish_retired().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_waiters_resume_after_first_observer_is_cancelled() {
    let sender = retire();
    let mut first = Box::pin(finish_retired());
    let mut second = Box::pin(finish_retired());
    assert_pending(first.as_mut()).await;
    assert_pending(second.as_mut()).await;
    drop(first);
    sender.send(()).unwrap();
    second.await.unwrap();
}

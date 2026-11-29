//! permission响应排空屏障；session/cancel在所有已接受回答写出之后发送。
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;

#[derive(Clone, Default)]
pub(crate) struct Pending(Arc<State>);
#[derive(Default)]
struct State {
    count: AtomicUsize,
    changed: Notify,
}

pub(crate) struct Flight(Pending);
impl Drop for Flight {
    fn drop(&mut self) {
        self.0.0.count.fetch_sub(1, Ordering::AcqRel);
        self.0.0.changed.notify_waiters();
    }
}
impl Pending {
    pub(crate) fn enter(&self) -> Flight {
        self.0.count.fetch_add(1, Ordering::AcqRel);
        Flight(self.clone())
    }
    pub(crate) async fn drain(&self) {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.0.count.load(Ordering::Acquire) == 0 {
                return;
            }
            changed.await;
        }
    }
}

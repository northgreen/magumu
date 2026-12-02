//! 单VM的poll局部调用通道。Pending/取消/panic后立即恢复，不注册线程析构器。
use std::{cell::RefCell, future::Future, rc::Rc};

#[derive(Clone)]
/// 单 VM 共享槽；只在 future 的一次 poll 内有效，不延长到整个 await
pub(super) struct CallScope<T>(Rc<RefCell<Option<T>>>);
impl<T> Default for CallScope<T> {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(None)))
    }
}
struct Restore<T> {
    slot: Rc<RefCell<Option<T>>>,
    previous: Option<T>,
}
impl<T> Drop for Restore<T> {
    fn drop(&mut self) {
        *self.slot.borrow_mut() = self.previous.take();
    }
}
impl<T: Clone> CallScope<T> {
    /// 克隆当前 poll 的通道，返回后不保留 RefCell 借用
    pub fn current(&self) -> Option<T> {
        self.0.borrow().clone()
    }
    /// 每次 poll 安装 value 并用 RAII 恢复旧值，允许嵌套及交错调用
    /// Pending/取消/panic 都不会把本次请求的 Host 留给其他调用
    pub async fn scope<F: Future>(&self, value: T, future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        std::future::poll_fn(|context| {
            // 借用只覆盖replace；执行用户future时没有RefCell借用，允许嵌套重入。
            let previous = self.0.replace(Some(value.clone()));
            let _restore = Restore {
                slot: self.0.clone(),
                previous,
            };
            future.as_mut().poll(context)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::poll_fn, task::Poll};
    #[tokio::test]
    async fn interleaved_calls_and_nested_reentry_restore_each_poll() {
        let scope = CallScope::default();
        let first = scope.scope(1, async {
            assert_eq!(scope.current(), Some(1));
            tokio::task::yield_now().await;
            assert_eq!(scope.current(), Some(1));
            scope
                .scope(3, async {
                    assert_eq!(scope.current(), Some(3));
                    tokio::task::yield_now().await;
                    assert_eq!(scope.current(), Some(3));
                })
                .await;
            assert_eq!(scope.current(), Some(1));
        });
        let second = scope.scope(2, async {
            assert_eq!(scope.current(), Some(2));
            tokio::task::yield_now().await;
            assert_eq!(scope.current(), Some(2));
        });
        tokio::join!(first, second);
        assert_eq!(scope.current(), None);
    }
    #[tokio::test]
    async fn pending_cancellation_and_panic_leave_no_active_host() {
        let scope = CallScope::default();
        {
            let future = scope.scope(7, std::future::pending::<()>());
            let mut future = std::pin::pin!(future);
            poll_fn(|context| {
                assert!(future.as_mut().poll(context).is_pending());
                assert_eq!(scope.current(), None);
                Poll::Ready(())
            })
            .await;
        }
        assert_eq!(scope.current(), None);
        let future = scope.scope(9, async { panic!("test scope unwinding") });
        let mut future = std::pin::pin!(future);
        poll_fn(|context| {
            let panic =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = future.as_mut().poll(context);
                }));
            assert!(panic.is_err());
            assert_eq!(scope.current(), None);
            Poll::Ready(())
        })
        .await;
    }
}

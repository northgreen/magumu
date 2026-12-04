//! 独立受管驱动创建；观察者取消只释放观察权，owner租约覆盖终态发布。
use crate::{Error, Result};
use composition_compat::{GuestContext, LocalFuture};
use futures_util::FutureExt;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::sync::Notify;

pub(super) type Creations<T> = Rc<RefCell<BTreeMap<Option<u64>, Creation<T>>>>;
pub(super) struct Creation<T>(Rc<State<T>>);
struct State<T> {
    result: RefCell<Option<Result<T>>>,
    changed: Notify,
}
impl<T> Clone for Creation<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> Creation<T> {
    pub(super) fn pending(&self) -> bool {
        self.0.result.borrow().is_none()
    }
    pub(super) fn same_version(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}
impl<T: Clone + 'static> Creation<T> {
    pub(super) fn start(
        owner: GuestContext,
        entries: Creations<T>,
        key: Option<u64>,
        build: LocalFuture<Result<T>>,
    ) -> Self {
        let creation = Self(Rc::new(State {
            result: RefCell::new(None),
            changed: Notify::new(),
        }));
        let driven = creation.clone();
        // 无业务等待者时仍由此任务推进；真实owner租约使退役等待创建排空。
        tokio::task::spawn_local(async move {
            let lease = owner.core_owner().pin_live().await;
            let result = match &lease {
                Ok(_) => std::panic::AssertUnwindSafe(build)
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| {
                        Err(Error::Protocol("模型工厂创建任务panic".into()))
                    }),
                Err(error) => Err(Error::Protocol(format!(
                    "模型创建owner已失效：{error}"
                ))),
            };
            let failed = result.is_err();
            *driven.0.result.borrow_mut() = Some(result);
            if failed {
                let mut entries = entries.borrow_mut();
                if entries
                    .get(&key)
                    .is_some_and(|current| current.same_version(&driven))
                {
                    entries.remove(&key);
                }
            }
            driven.0.changed.notify_waiters();
            drop(lease);
        });
        creation
    }
    pub(super) async fn wait(&self) -> Result<T> {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(result) = self.0.result.borrow().clone() {
                return result;
            }
            changed.await;
        }
    }
}
impl<T> super::factory_cache::Pending for Creation<T> {
    fn pending(&self) -> bool {
        self.pending()
    }
}

#[cfg(test)]
#[path = "factory_creation_tests.rs"]
mod tests;

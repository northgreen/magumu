//! 取消所有观察者后仍完成创建；版本比较保护重试，owner退役等待排空。
use super::*;
use crate::{
    Application,
    model_bridge::factory_cache::{CacheKey, FactoryCache},
};
use proptest::prelude::*;
use std::{cell::Cell, future::Future, time::Duration};
#[path = "factory_creation_worker_tests.rs"]
mod worker;

impl CacheKey for usize {
    fn owned_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
    }
}
fn run(future: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(Duration::from_secs(10), future)
                .await
                .unwrap();
        }));
}
fn table() -> Creations<usize> {
    Rc::new(RefCell::new(BTreeMap::new()))
}
fn start(
    owner: &GuestContext,
    entries: &Creations<usize>,
    key: usize,
    release: Rc<Notify>,
    completed: Rc<Cell<usize>>,
    fail: bool,
) -> Creation<usize> {
    let creation = Creation::start(
        owner.clone(),
        entries.clone(),
        Some(key as u64),
        Box::pin(async move {
            release.notified().await;
            completed.set(completed.get() + 1);
            if fail {
                Err(Error::Protocol("injected factory creation failure".into()))
            } else {
                Ok(key)
            }
        }),
    );
    entries
        .borrow_mut()
        .insert(Some(key as u64), creation.clone());
    creation
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn all_waiters_cancel_then_capacity_recovers(capacity in 1usize..16, observers in 1usize..8) {
        run(async move {
            let app = Application::new(); app.start().await.unwrap();
            let owner = app.scope("creation.owner", vec![]).await.unwrap();
            let entries = table();
            let mut cache = FactoryCache::new(capacity, 8192);
            let mut releases = Vec::new();
            let mut held = Vec::new();
            let completed = Rc::new(Cell::new(0));
            let mut waiters = Vec::new();
            for key in 0..capacity {
                let release = Rc::new(Notify::new());
                let value = cache.get_or_insert(key, || start(&owner.context(), &entries, key, release.clone(), completed.clone(), false)).unwrap();
                for _ in 0..observers {
                    let value = value.clone();
                    waiters.push(tokio::task::spawn_local(async move { value.wait().await }));
                }
                let same = cache.get_or_insert(key, || panic!("并发观察者须复用同版本")).unwrap();
                assert!(same.same_version(&value));
                held.push(value); releases.push(release);
            }
            assert!(matches!(cache.get_or_insert(capacity, || panic!("pending满载应拒绝创建")), Err(composition_compat::Error::Busy)));
            tokio::task::yield_now().await;
            for waiter in waiters { waiter.abort(); let _ = waiter.await; }
            for release in releases { release.notify_one(); }
            // 业务观察者全部消失，只有独立驱动任务还能完成原版本。
            while held.iter().any(Creation::pending) { tokio::task::yield_now().await; }
            assert_eq!(completed.get(), capacity);
            let release = Rc::new(Notify::new());
            let next = cache.get_or_insert(capacity, || start(&owner.context(), &entries, capacity, release.clone(), completed.clone(), false)).unwrap();
            release.notify_one();
            assert_eq!(next.wait().await.unwrap(), capacity);
            assert_eq!(cache.len(), capacity);
            owner.close().await.unwrap(); app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        });
    }
    #[test]
    fn stale_failed_creations_preserve_replacement_versions(count in 1usize..16) {
        run(async move {
            let app = Application::new(); app.start().await.unwrap();
            let owner = app.scope("creation.version", vec![]).await.unwrap();
            let entries = table(); let completed = Rc::new(Cell::new(0));
            let mut pairs = Vec::new();
            for key in 0..count {
                let old_release = Rc::new(Notify::new());
                let old = start(&owner.context(), &entries, key, old_release.clone(), completed.clone(), true);
                let new_release = Rc::new(Notify::new());
                let new = start(&owner.context(), &entries, key, new_release.clone(), completed.clone(), false);
                pairs.push((key, old, old_release, new, new_release));
            }
            for (key, old, release, new, new_release) in pairs {
                release.notify_one(); assert!(old.wait().await.is_err());
                assert!(entries.borrow().get(&Some(key as u64)).unwrap().same_version(&new));
                new_release.notify_one(); assert_eq!(new.wait().await.unwrap(), key);
            }
            assert_eq!(completed.get(), count * 2);
            owner.close().await.unwrap(); app.shutdown().await.unwrap();
        });
    }
}
#[tokio::test]
async fn owner_close_waits_for_abandoned_creation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("creation.close", vec![]).await.unwrap();
            let entered = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            let entries = table();
            let pending = Creation::start(
                owner.context(),
                entries.clone(),
                None,
                Box::pin({
                    let (entered, release) = (entered.clone(), release.clone());
                    async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(7usize)
                    }
                }),
            );
            entries.borrow_mut().insert(None, pending.clone());
            entered.notified().await;
            let closing = tokio::task::spawn_local(owner.close());
            tokio::task::yield_now().await;
            assert!(!closing.is_finished(), "owner退役须等待创建租约");
            release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), closing)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(!pending.pending());
            assert_eq!(pending.wait().await.unwrap(), 7);
            app.shutdown().await.unwrap();
        })
        .await;
}

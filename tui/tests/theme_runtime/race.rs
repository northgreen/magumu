//! 不允许旧异步快照借用另一轮reload的新revision取得提交权
use composition_compat::{ExportObject, Result, component_interface};
use composition_host::Application;
use magumu_tui::components::{
    appearance,
    theme_provider::{self, ProviderSnapshot},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio::sync::Notify;

struct DeferredProvider {
    source: Rc<RefCell<ProviderSnapshot>>,
    defer_once: Cell<bool>,
    started: Rc<Notify>,
    release: Rc<Notify>,
}
#[component_interface(namespace = "ui", name = "theme_provider", version = 3)]
impl DeferredProvider {
    pub fn revision(&self) -> Result<u64> {
        Ok(self.source.borrow().revision)
    }
    pub async fn snapshot(&self) -> Result<ProviderSnapshot> {
        let snapshot = self.source.borrow().clone();
        if self.defer_once.replace(false) {
            self.started.notify_one();
            self.release.notified().await;
        }
        Ok(snapshot)
    }
}
struct DeferredV2 {
    inner: Rc<DeferredProvider>,
}
#[component_interface(namespace = "ui", name = "theme_provider", version = 2)]
impl DeferredV2 {
    pub async fn snapshot(
        &self,
    ) -> Result<magumu_tui::scene::highlight::Theme> {
        Ok(self.inner.snapshot().await?.theme)
    }
}
#[tokio::test]
async fn stale_async_snapshot_cannot_claim_a_newer_attempts_revision() {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new()
        .run_until(check_race(true))
        .await;
}
#[tokio::test]
async fn overlapping_v2_reloads_cannot_restore_the_older_snapshot() {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new()
        .run_until(check_race(false))
        .await;
}
async fn check_race(modern: bool) {
    let app = Application::new();
    app.start().await.unwrap();
    let root = app.scope_root("theme.race", vec![]).await.unwrap();
    let (changes, _) = tokio::sync::watch::channel(0);
    let appearance = appearance::install(&app, &root.context(), changes)
        .await
        .unwrap();
    appearance
        .select(appearance.theme().revision, "provider")
        .await
        .unwrap();
    let source = Rc::new(RefCell::new(ProviderSnapshot {
        revision: 1,
        theme: theme_provider::builtin_theme("frappe").unwrap(),
    }));
    let started = Rc::new(Notify::new());
    let release = Rc::new(Notify::new());
    let service = Rc::new(DeferredProvider {
        source: source.clone(),
        defer_once: Cell::new(true),
        started: started.clone(),
        release: release.clone(),
    });
    let contract = if modern {
        DeferredProvider::contract()
    } else {
        DeferredV2::contract()
    };
    let provider = app
        .provide(contract, move |owner, executor| {
            let service = service.clone();
            Box::pin(async move {
                if modern {
                    service.export(&executor, owner)
                } else {
                    Rc::new(DeferredV2 { inner: service })
                        .export(&executor, owner)
                }
            })
        })
        .await
        .unwrap();
    verify_cutover(
        &app,
        &root.context(),
        &appearance,
        source,
        started,
        release,
        modern,
    )
    .await;
    provider.retire().await.unwrap();
    root.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
async fn verify_cutover(
    app: &Application,
    parent: &composition_compat::GuestContext,
    appearance: &appearance::Appearance,
    source: Rc<RefCell<ProviderSnapshot>>,
    started: Rc<Notify>,
    release: Rc<Notify>,
    modern: bool,
) {
    let (old_app, old_parent, old_appearance) =
        (app.clone(), parent.clone(), appearance.clone());
    let old = tokio::task::spawn_local(async move {
        old_appearance.reload(&old_app, &old_parent).await
    });
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    source.borrow_mut().revision = 2;
    source.borrow_mut().theme = magumu_theme_module::theme("latte").unwrap();
    tokio::time::timeout(
        Duration::from_secs(3),
        appearance.reload(app, parent),
    )
    .await
    .unwrap()
    .unwrap();
    let valid = appearance.theme();
    assert_eq!(appearance.snapshot().provider_revision, modern.then_some(2));
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), old)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(&valid, &appearance.theme()));
    assert_eq!(appearance.snapshot().theme.palette["base"], "#eff1f5");
}

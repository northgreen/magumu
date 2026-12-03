use super::*;
use std::cell::Cell;
use std::time::Duration;
use tokio::sync::Notify;

struct DeferredRevision {
    source: Rc<RefCell<theme_provider::ProviderSnapshot>>,
    defer: Cell<bool>,
    fail: Cell<bool>,
    snapshots: Cell<usize>,
    started: Notify,
    release: Notify,
}

#[component_interface(namespace = "ui", name = "theme_provider", version = 3)]
impl DeferredRevision {
    pub async fn revision(&self) -> Result<u64> {
        let revision = self.source.borrow().revision;
        if self.defer.replace(false) {
            self.started.notify_one();
            self.release.notified().await;
            if self.fail.get() {
                return Err(Error::Script("deferred revision failed".into()));
            }
        }
        Ok(revision)
    }

    pub fn snapshot(&self) -> Result<theme_provider::ProviderSnapshot> {
        self.snapshots.set(self.snapshots.get() + 1);
        Ok(self.source.borrow().clone())
    }
}

#[tokio::test]
async fn replace_during_revision_discards_old_discovery_and_preserves_refresh()
{
    tokio::task::LocalSet::new()
        .run_until(check_cutover(false))
        .await;
}

#[tokio::test]
async fn replace_during_revision_discards_old_header_error() {
    tokio::task::LocalSet::new()
        .run_until(check_cutover(true))
        .await;
}

fn explicit_theme() -> Theme {
    let mut theme = theme_provider::builtin_theme("frappe").unwrap();
    theme.palette.insert("base".into(), "#eff1f5".into());
    theme
}

async fn check_cutover(fail: bool) {
    let app = Application::new();
    app.start().await.unwrap();
    let root = app
        .scope_root("theme.discovery.race", vec![])
        .await
        .unwrap();
    let parent = root.context();
    let (changes, _) = watch::channel(0);
    let appearance =
        super::super::install(&app, &parent, changes).await.unwrap();
    appearance
        .select(appearance.theme().revision, "provider")
        .await
        .unwrap();
    let source = Rc::new(RefCell::new(theme_provider::ProviderSnapshot {
        revision: 1,
        theme: theme_provider::builtin_theme("frappe").unwrap(),
    }));
    let service = Rc::new(DeferredRevision {
        source: source.clone(),
        defer: Cell::new(false),
        fail: Cell::new(fail),
        snapshots: Cell::new(0),
        started: Notify::new(),
        release: Notify::new(),
    });
    let exported = service.clone();
    let provider = app
        .provide(DeferredRevision::contract(), move |owner, executor| {
            let service = exported.clone();
            Box::pin(async move { service.export(&executor, owner) })
        })
        .await
        .unwrap();
    appearance.reload(&app, &parent).await.unwrap();
    assert_eq!(service.snapshots.get(), 1);

    source.borrow_mut().revision = 2;
    service.defer.set(true);
    let (old_appearance, old_app, old_parent) =
        (appearance.clone(), app.clone(), parent.clone());
    let old = tokio::task::spawn_local(async move {
        old_appearance.poll_source(&old_app, &old_parent).await
    });
    tokio::time::timeout(Duration::from_secs(3), service.started.notified())
        .await
        .unwrap();
    appearance
        .replace(appearance.theme().revision, explicit_theme())
        .await
        .unwrap();
    let explicit = appearance.theme();
    assert_eq!(appearance.snapshot().theme.palette["base"], "#eff1f5");
    service.release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(3), old)
        .await
        .unwrap()
        .unwrap();
    if fail {
        let error = result.expect_err("旧提供者失败仍须沿受管调用返回");
        assert!(
            matches!(
                &error,
                Error::Core(composition_core::Error::ActivationFailed(text))
                    if text.contains("deferred revision failed")
            ),
            "受管调用必须保留提供者失败：{error:?}"
        );
    } else {
        result.unwrap();
    }
    assert!(Arc::ptr_eq(&explicit, &appearance.theme()));
    assert_eq!(service.snapshots.get(), 1, "旧发现应在快照读取前退出");
    assert!(appearance.snapshot().source_error.is_none());
    assert!(!appearance.source_dirty.get());

    source.borrow_mut().revision = 3;
    appearance.poll_source(&app, &parent).await.unwrap();
    assert_eq!(appearance.snapshot().provider_revision, Some(3));
    assert_eq!(appearance.snapshot().theme.palette["base"], "#303446");
    assert_eq!(service.snapshots.get(), 2);
    appearance
        .replace(appearance.theme().revision, explicit_theme())
        .await
        .unwrap();
    appearance.reload(&app, &parent).await.unwrap();
    assert_eq!(appearance.snapshot().provider_revision, Some(3));
    assert_eq!(appearance.snapshot().theme.palette["base"], "#303446");
    assert_eq!(service.snapshots.get(), 3);

    provider.retire().await.unwrap();
    root.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

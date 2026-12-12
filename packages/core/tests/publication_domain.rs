//! 真实第二线程 LocalSet 的发布提交、拒绝与取消观察回归。
mod support;
use composition_core::*;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread::{JoinHandle, ThreadId},
};
use tokio::sync::{mpsc, oneshot};

const KEY: Key<u64> = Key::new("domain.service");
type Action = Box<dyn FnOnce(&mut Option<LocalPublicationDomain>) + Send>;

struct Ui {
    tx: mpsc::UnboundedSender<Action>,
    thread: JoinHandle<()>,
    id: ThreadId,
}
impl Ui {
    async fn new() -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Action>();
        let (ready, started) = oneshot::channel();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(tokio::task::LocalSet::new().run_until(async {
                    let mut domain = Some(PublicationDomain::install_local());
                    ready.send(std::thread::current().id()).unwrap();
                    while let Some(action) = rx.recv().await {
                        action(&mut domain);
                    }
                    drop(domain);
                }));
        });
        Self {
            tx,
            thread,
            id: started.await.unwrap(),
        }
    }
    async fn run<R: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Option<LocalPublicationDomain>) -> R
        + Send
        + 'static,
    ) -> R {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(Box::new(move |domain| {
                let _ = reply.send(action(domain));
            }))
            .unwrap();
        response.await.unwrap()
    }
    fn stop(self) {
        drop(self.tx);
        self.thread.join().unwrap();
    }
}

struct Candidate {
    publication: Publication,
    changes: Vec<DiscoveryChange>,
    old: BindingId,
    new: BindingId,
    revision: u64,
}
async fn candidate(runtime: &Runtime) -> Candidate {
    candidate_for(runtime, KEY).await
}
async fn candidate_for(runtime: &Runtime, key: Key<u64>) -> Candidate {
    let component = || {
        support::component(
            "provider",
            ComponentSpec::new().provide(key),
            move |ctx| async move { ctx.provide(key, 1).await },
        )
    };
    runtime.insert(component(), View::default()).await.unwrap();
    support::settled(runtime).await;
    let old = runtime
        .provider(key.service(), View::default())
        .await
        .unwrap()
        .unwrap();
    let staging = View::default()
        .isolate_service(key.service(), RealmId::new())
        .stage_publication(vec![old]);
    let publication = staging.publication().unwrap();
    runtime.insert(component(), staging.clone()).await.unwrap();
    support::settled(runtime).await;
    let new = runtime
        .provider(key.service(), staging)
        .await
        .unwrap()
        .unwrap();
    let revision = runtime.discovery_revision().await.unwrap();
    Candidate {
        publication,
        old,
        new,
        revision,
        changes: vec![DiscoveryChange {
            key: key.service(),
            view: View::default(),
            expected: Some(old),
            candidate: new,
        }],
    }
}

#[tokio::test]
async fn foreign_domain_validates_and_imports_on_ui_with_conflicts_preserving_old()
 {
    let runtime = Runtime::new();
    let candidate = candidate(&runtime).await;
    let ui = Ui::new().await;
    let revision = Arc::new(AtomicU64::new(2));
    let imports = Arc::new(AtomicUsize::new(0));
    let threads = Arc::new(Mutex::new(Vec::new()));
    let publication = candidate.publication.clone();
    let expected_ui = ui.id;
    let observed = revision.clone();
    let imported = imports.clone();
    let trace = threads.clone();
    ui.run(move |_| {
        let state = Rc::new(Cell::new(0));
        let checked = state.clone();
        publication
            .stage_local(
                &PublicationResource::default(),
                move || {
                    assert_eq!(std::thread::current().id(), expected_ui);
                    assert_eq!(checked.get(), 0);
                    if observed.load(Ordering::SeqCst) != 1 {
                        return Err(Error::RevisionConflict {
                            expected: 1,
                            actual: 2,
                        });
                    }
                    Ok(())
                },
                move || {
                    state.set(1);
                    trace.lock().unwrap().push(std::thread::current().id());
                    imported.fetch_add(1, Ordering::SeqCst);
                },
            )
            .unwrap();
    })
    .await;
    assert_eq!(
        runtime
            .cutover(candidate.revision, candidate.changes.clone())
            .await
            .unwrap_err(),
        Error::RevisionConflict {
            expected: 1,
            actual: 2
        }
    );
    assert!(!candidate.publication.is_visible());
    assert_eq!(imports.load(Ordering::SeqCst), 0);
    assert_eq!(
        runtime
            .provider(KEY.service(), View::default())
            .await
            .unwrap(),
        Some(candidate.old)
    );
    revision.store(1, Ordering::SeqCst);
    runtime
        .cutover(candidate.revision, candidate.changes)
        .await
        .unwrap();
    assert!(candidate.publication.is_visible());
    assert_eq!(imports.load(Ordering::SeqCst), 1);
    assert_eq!(*threads.lock().unwrap(), vec![ui.id]);
    assert_eq!(
        runtime
            .provider(KEY.service(), View::default())
            .await
            .unwrap(),
        Some(candidate.new)
    );
    runtime.shutdown().await.unwrap();
    ui.stop();
}

#[tokio::test]
async fn duplicate_resource_and_closed_domain_keep_coordinator_and_old_provider()
 {
    let runtime = Runtime::new();
    let candidate = candidate(&runtime).await;
    let ui = Ui::new().await;
    let publication = candidate.publication.clone();
    ui.run(move |_| {
        let resource = PublicationResource::default();
        for _ in 0..2 {
            publication
                .stage_local(
                    &resource,
                    || Ok(()),
                    || {
                        panic!("duplicate resource must never import");
                    },
                )
                .unwrap();
        }
    })
    .await;
    assert_eq!(
        runtime
            .cutover(candidate.revision, candidate.changes.clone())
            .await
            .unwrap_err(),
        Error::InvalidDiscoveryBatch
    );
    ui.run(|domain| drop(domain.take())).await;
    assert_eq!(
        runtime
            .cutover(candidate.revision, candidate.changes)
            .await
            .unwrap_err(),
        Error::InvalidDiscoveryBatch
    );
    assert!(!candidate.publication.is_visible());
    assert_eq!(
        runtime
            .provider(KEY.service(), View::default())
            .await
            .unwrap(),
        Some(candidate.old)
    );
    runtime.shutdown().await.unwrap();
    ui.stop();
}

#[tokio::test]
async fn cancelling_observer_after_acceptance_keeps_driver_and_commits() {
    let runtime = Runtime::new();
    let candidate = candidate(&runtime).await;
    let ui = Ui::new().await;
    let publication = candidate.publication.clone();
    let (checked, accepted) = oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    ui.run(move |_| {
        let checked = Cell::new(Some(checked));
        publication
            .stage_local(
                &PublicationResource::default(),
                move || {
                    checked.take().unwrap().send(()).unwrap();
                    // 测试闸门固定取消发生在已接受提交中；生产回调只执行同步内存操作。
                    gate.recv().unwrap();
                    Ok(())
                },
                || {},
            )
            .unwrap();
    })
    .await;
    let submitting = runtime.clone();
    let task = tokio::spawn(async move {
        submitting
            .cutover(candidate.revision, candidate.changes)
            .await
    });
    accepted.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    assert_eq!(
        runtime
            .provider(KEY.service(), View::default())
            .await
            .unwrap(),
        Some(candidate.new)
    );
    assert!(candidate.publication.is_visible());
    runtime.shutdown().await.unwrap();
    ui.stop();
}

#[tokio::test]
async fn batch_spanning_two_domains_preserves_every_old_slot() {
    let runtime = Runtime::new();
    let first = candidate_for(&runtime, KEY).await;
    let other = Key::<u64>::unique("domain.other");
    let second = candidate_for(&runtime, other).await;
    let left = Ui::new().await;
    let right = Ui::new().await;
    for (ui, publication) in [
        (&left, first.publication.clone()),
        (&right, second.publication.clone()),
    ] {
        ui.run(move |_| {
            publication
                .stage_local(
                    &PublicationResource::default(),
                    || Ok(()),
                    || panic!("mixed domain imported"),
                )
                .unwrap();
        })
        .await;
    }
    let changes = first.changes.into_iter().chain(second.changes).collect();
    assert_eq!(
        runtime.cutover(second.revision, changes).await.unwrap_err(),
        Error::InvalidDiscoveryBatch
    );
    assert_eq!(
        runtime
            .providers(vec![KEY.service(), other.service()], View::default())
            .await
            .unwrap(),
        vec![Some(first.old), Some(second.old)]
    );
    assert!(!first.publication.is_visible());
    assert!(!second.publication.is_visible());
    runtime.shutdown().await.unwrap();
    left.stop();
    right.stop();
}

#[tokio::test]
async fn foreign_thread_without_domain_still_rejects_cutover() {
    let runtime = Runtime::new();
    let candidate = candidate(&runtime).await;
    let ui = Ui::new().await;
    let publication = candidate.publication.clone();
    ui.run(move |domain| {
        drop(domain.take());
        publication
            .stage_local(
                &PublicationResource::default(),
                || Ok(()),
                || panic!("unregistered thread imported"),
            )
            .unwrap();
    })
    .await;
    assert_eq!(
        runtime
            .cutover(candidate.revision, candidate.changes)
            .await
            .unwrap_err(),
        Error::InvalidDiscoveryBatch
    );
    assert_eq!(
        runtime
            .provider(KEY.service(), View::default())
            .await
            .unwrap(),
        Some(candidate.old)
    );
    assert!(!candidate.publication.is_visible());
    runtime.shutdown().await.unwrap();
    ui.stop();
}

#[tokio::test]
async fn check_panic_preserves_runtime_and_old_provider() {
    let runtime = Runtime::new();
    let candidate = candidate(&runtime).await;
    let ui = Ui::new().await;
    let publication = candidate.publication.clone();
    ui.run(move |_| {
        publication
            .stage_local(
                &PublicationResource::default(),
                || panic!("trusted validation panic"),
                || panic!("failed validation imported"),
            )
            .unwrap();
    })
    .await;
    assert_eq!(
        runtime
            .cutover(candidate.revision, candidate.changes)
            .await
            .unwrap_err(),
        Error::TaskPanicked(
            "publication check: trusted validation panic".into()
        )
    );
    runtime.status().await.unwrap();
    assert_eq!(
        runtime
            .provider(KEY.service(), View::default())
            .await
            .unwrap(),
        Some(candidate.old)
    );
    assert!(!candidate.publication.is_visible());
    assert_eq!(ui.run(|_| std::thread::current().id()).await, ui.id);
    runtime.shutdown().await.unwrap();
    ui.stop();
}

async fn panic_with_accepted_resource(apply_panic: bool) {
    use tokio::sync::Notify;
    let runtime = Runtime::new();
    let candidate = candidate(&runtime).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let cleaned = Arc::new(Notify::new());
    let acquired = started.clone();
    let gate = release.clone();
    let undone = cleaned.clone();
    let resource = runtime
        .insert(
            support::component(
                "accepted-resource",
                ComponentSpec::new(),
                move |ctx| {
                    let acquired = acquired.clone();
                    let gate = gate.clone();
                    let undone = undone.clone();
                    async move {
                        ctx.effect("real resource", move || async move {
                            acquired.notify_one();
                            gate.notified().await;
                            Ok(Effect::new(
                                (),
                                Undo::new(move |_| async move {
                                    undone.notify_one();
                                    Ok(())
                                }),
                            ))
                        })
                        .await
                    }
                },
            ),
            View::default(),
        )
        .await
        .unwrap();
    started.notified().await;
    let ui = Ui::new().await;
    let publication = candidate.publication.clone();
    let applied = Arc::new(AtomicUsize::new(0));
    let changed = applied.clone();
    ui.run(move |_| {
        publication
            .stage_local(
                &PublicationResource::default(),
                move || {
                    if !apply_panic {
                        panic!("check failed")
                    }
                    Ok(())
                },
                move || {
                    changed.fetch_add(1, Ordering::SeqCst);
                    panic!("apply failed");
                },
            )
            .unwrap();
    })
    .await;
    let error = runtime
        .cutover(candidate.revision, candidate.changes)
        .await
        .unwrap_err();
    let snapshot = runtime.status().await.unwrap();
    assert!(
        snapshot
            .get(resource)
            .unwrap()
            .blockers
            .iter()
            .any(|blocker| matches!(blocker, Blocker::InFlight { .. }))
    );
    if apply_panic {
        assert_eq!(error, Error::PublicationFault("apply failed".into()));
        let faulted = snapshot.get(candidate.new.fiber).unwrap();
        assert_eq!(faulted.state, FiberState::Faulted);
        assert_eq!(faulted.error.as_deref(), Some(&error));
        assert!(faulted.pending_effects > 0);
        assert_eq!(candidate.publication.fault(), Some(error));
        assert!(candidate.publication.has_shared_effects());
        assert_eq!(applied.load(Ordering::SeqCst), 1);
    } else {
        assert_eq!(
            error,
            Error::TaskPanicked("publication check: check failed".into())
        );
        assert_eq!(
            runtime
                .provider(KEY.service(), View::default())
                .await
                .unwrap(),
            Some(candidate.old)
        );
        assert_eq!(applied.load(Ordering::SeqCst), 0);
    }
    assert!(!candidate.publication.is_visible());
    runtime.retire(resource).await.unwrap();
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(3), cleaned.notified())
        .await
        .unwrap();
    // Undo真实执行后协调器仍处理完成事件，原资源可以安全移除。
    if apply_panic {
        assert!(matches!(
            support_settle(&runtime).await,
            Err(Error::Faulted(_))
        ));
        assert!(matches!(runtime.shutdown().await, Err(Error::Faulted(_))));
        let snapshot = runtime.status().await.unwrap();
        let resource = snapshot.get(resource).unwrap();
        assert!(resource.blockers.is_empty());
        assert_eq!(resource.pending_effects, 0);
        let retained = snapshot.get(candidate.new.fiber).unwrap();
        assert_eq!(retained.state, FiberState::Faulted);
        assert!(retained.pending_effects > 0);
    } else {
        support::settled(&runtime).await;
        runtime.remove_tree(resource).await.unwrap();
        runtime.shutdown().await.unwrap();
    }
    ui.stop();
}

async fn support_settle(runtime: &Runtime) -> Result<Snapshot> {
    runtime
        .settle_timeout(std::time::Duration::from_secs(3))
        .await
}

#[tokio::test]
async fn check_panic_keeps_accepted_acquisition_and_real_undo() {
    panic_with_accepted_resource(false).await;
}

#[tokio::test]
async fn apply_panic_retains_fault_and_drains_other_accepted_resource() {
    panic_with_accepted_resource(true).await;
}

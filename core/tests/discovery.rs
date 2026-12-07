//! 批次发现以运行中的提供者身份为验收，不以接口存在替代原子行为
mod support;
use composition_core::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const LEFT: Key<u64> = Key::new("batch.left");
const RIGHT: Key<u64> = Key::new("batch.right");

#[tokio::test]
async fn private_lifecycle_wakes_without_self_exciting_discovery_or_queries() {
    let runtime = Runtime::new();
    let mut lifecycle = runtime.subscribe_lifecycle();
    let discovery = runtime.subscribe_discovery();
    let private = runtime
        .insert(
            support::component("private", ComponentSpec::new(), |_| async {
                Ok(())
            }),
            View::default(),
        )
        .await
        .unwrap();
    support::settled(&runtime).await;
    lifecycle.changed().await.unwrap();
    lifecycle.borrow_and_update();
    assert!(!discovery.has_changed().unwrap());
    runtime.status().await.unwrap();
    assert!(!lifecycle.has_changed().unwrap());
    runtime.retire(private).await.unwrap();
    support::settled(&runtime).await;
    lifecycle.changed().await.unwrap();
    runtime.remove_tree(private).await.unwrap();
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn discovery_notifications_ignore_queries_and_wake_on_retirement() {
    let runtime = Runtime::new();
    let mut changes = runtime.subscribe_discovery();
    runtime.status().await.unwrap();
    runtime.discovery_revision().await.unwrap();
    assert!(!changes.has_changed().unwrap());
    let provider = runtime
        .insert(pair("observed", Arc::default()), View::default())
        .await
        .unwrap();
    support::settled(&runtime).await;
    changes.changed().await.unwrap();
    changes.borrow_and_update();
    runtime.status().await.unwrap();
    assert!(!changes.has_changed().unwrap(), "查询不能自激刷新");
    runtime.retire(provider).await.unwrap();
    support::settled(&runtime).await;
    changes.changed().await.unwrap();
    assert!(
        runtime
            .provider(LEFT.service(), View::default())
            .await
            .unwrap()
            .is_none()
    );
    runtime.shutdown().await.unwrap();
}

fn pair(label: &str, count: Arc<AtomicUsize>) -> Component {
    support::component(
        label,
        ComponentSpec::new().provide(LEFT).provide(RIGHT),
        move |ctx| {
            count.fetch_add(1, Ordering::SeqCst);
            async move {
                ctx.provide(LEFT, 1).await?;
                ctx.provide(RIGHT, 2).await
            }
        },
    )
}

fn change(
    key: ServiceKey,
    old: BindingId,
    candidate: BindingId,
) -> DiscoveryChange {
    DiscoveryChange {
        key,
        expected: Some(old),
        candidate,
        view: View::default(),
    }
}

#[tokio::test]
async fn stale_resource_creator_epoch_rejects_the_whole_cutover() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let runtime = Runtime::new_local();
            runtime
                .insert(pair("old", Arc::default()), View::default())
                .await
                .unwrap();
            support::settled(&runtime).await;
            let old = runtime
                .provider(LEFT.service(), View::default())
                .await
                .unwrap()
                .unwrap();
            let realm = RealmId::new();
            let staging = View::default()
                .isolate_service(LEFT.service(), realm)
                .isolate_service(RIGHT.service(), realm)
                .stage_publication(vec![old]);
            let publication = staging.publication().unwrap();
            runtime
                .insert(pair("candidate", Arc::default()), staging.clone())
                .await
                .unwrap();
            support::settled(&runtime).await;
            let candidate = runtime
                .provider(LEFT.service(), staging)
                .await
                .unwrap()
                .unwrap();
            let mut stale_creator = candidate;
            stale_creator.epoch += 1;
            publication.require_live_owner(stale_creator);
            let applied = Arc::new(AtomicUsize::new(0));
            let imported = applied.clone();
            publication
                .stage_local(
                    &PublicationResource::default(),
                    || Ok(()),
                    move || {
                        imported.fetch_add(1, Ordering::SeqCst);
                    },
                )
                .unwrap();
            let revision = runtime.discovery_revision().await.unwrap();
            let error = runtime
                .cutover(
                    revision,
                    vec![
                        change(LEFT.service(), old, candidate),
                        change(RIGHT.service(), old, candidate),
                    ],
                )
                .await
                .unwrap_err();
            assert_eq!(error, Error::StaleActivation);
            assert_eq!(applied.load(Ordering::SeqCst), 0);
            assert_eq!(
                runtime
                    .provider(LEFT.service(), View::default())
                    .await
                    .unwrap(),
                Some(old)
            );
            assert!(!publication.is_visible());
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn discovery_batch_checks_revision_epoch_and_switches_all_slots_without_factory_replay()
 {
    let runtime = Runtime::new();
    let old_calls = Arc::new(AtomicUsize::new(0));
    let new_calls = Arc::new(AtomicUsize::new(0));
    let old = runtime
        .insert(pair("old", old_calls.clone()), View::default())
        .await
        .unwrap();
    support::settled(&runtime).await;
    let old_binding = runtime
        .provider(LEFT.service(), View::default())
        .await
        .unwrap()
        .unwrap();
    let realm = RealmId::new();
    let staging = View::default()
        .isolate_service(LEFT.service(), realm)
        .isolate_service(RIGHT.service(), realm)
        .stage_publication(vec![old_binding]);
    let publication = staging.publication().unwrap();
    assert!(!publication.is_visible());
    assert!(publication.replaces(old_binding));
    let candidate = runtime
        .insert(pair("candidate", new_calls.clone()), staging.clone())
        .await
        .unwrap();
    support::settled(&runtime).await;
    let candidate_binding = runtime
        .provider(LEFT.service(), staging)
        .await
        .unwrap()
        .unwrap();
    let revision = runtime.discovery_revision().await.unwrap();
    let batch = vec![
        change(LEFT.service(), old_binding, candidate_binding),
        change(RIGHT.service(), old_binding, candidate_binding),
    ];

    // 冲突与不完整批次不修改任何发现或激活代次
    assert!(matches!(
        runtime.cutover(revision - 1, batch.clone()).await,
        Err(Error::RevisionConflict { .. })
    ));
    let mut stale_epoch = batch.clone();
    stale_epoch[1].candidate.epoch += 1;
    assert_eq!(
        runtime.cutover(revision, stale_epoch).await.unwrap_err(),
        Error::StaleActivation
    );
    assert_eq!(
        runtime
            .cutover(revision, vec![batch[0].clone()])
            .await
            .unwrap_err(),
        Error::InvalidDiscoveryBatch
    );
    assert_eq!(
        runtime
            .providers(vec![LEFT.service(), RIGHT.service()], View::default())
            .await
            .unwrap(),
        vec![Some(old_binding), Some(old_binding)]
    );
    assert_eq!(old_calls.load(Ordering::SeqCst), 1);
    assert_eq!(new_calls.load(Ordering::SeqCst), 1);
    assert!(!publication.is_visible(), "失败批次不能发布附属目录");

    // 单个core命令发布全部接口，观察者只能见到整套新绑定
    let committed = runtime.cutover(revision, batch).await.unwrap();
    assert!(publication.is_visible(), "成功发现与附属目录共享发布边界");
    assert_eq!(committed.displaced, vec![old]);
    assert_eq!(
        runtime
            .providers(vec![LEFT.service(), RIGHT.service()], View::default())
            .await
            .unwrap(),
        vec![Some(candidate_binding), Some(candidate_binding)]
    );
    let snapshot = support::settled(&runtime).await;
    assert!(snapshot.get(old).unwrap().retired);
    assert_eq!(
        snapshot.get(candidate).unwrap().epoch,
        candidate_binding.epoch
    );
    assert_eq!(old_calls.load(Ordering::SeqCst), 1);
    assert_eq!(new_calls.load(Ordering::SeqCst), 1);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn local_participants_validate_before_discovery_and_apply_once_in_cutover()
 {
    use std::{cell::Cell, rc::Rc};
    tokio::task::LocalSet::new()
        .run_until(async {
            let runtime = Runtime::new_local();
            runtime
                .insert(pair("old", Arc::default()), View::default())
                .await
                .unwrap();
            support::settled(&runtime).await;
            let old = runtime
                .provider(LEFT.service(), View::default())
                .await
                .unwrap()
                .unwrap();
            let realm = RealmId::new();
            let staging = View::default()
                .isolate_service(LEFT.service(), realm)
                .isolate_service(RIGHT.service(), realm)
                .stage_publication(vec![old]);
            let publication = staging.publication().unwrap();
            let current = Rc::new(Cell::new(2));
            let observed = current.clone();
            let imports = Rc::new(Cell::new(0));
            let applied = imports.clone();
            publication
                .stage_local(
                    &PublicationResource::default(),
                    move || {
                        let actual = observed.get();
                        if actual != 1 {
                            return Err(Error::RevisionConflict {
                                expected: 1,
                                actual,
                            });
                        }
                        Ok(())
                    },
                    move || applied.set(applied.get() + 1),
                )
                .unwrap();
            runtime
                .insert(pair("candidate", Arc::default()), staging.clone())
                .await
                .unwrap();
            support::settled(&runtime).await;
            let candidate = runtime
                .provider(LEFT.service(), staging)
                .await
                .unwrap()
                .unwrap();
            let batch = vec![
                change(LEFT.service(), old, candidate),
                change(RIGHT.service(), old, candidate),
            ];
            let revision = runtime.discovery_revision().await.unwrap();
            assert_eq!(
                runtime.cutover(revision, batch.clone()).await.unwrap_err(),
                Error::RevisionConflict {
                    expected: 1,
                    actual: 2
                }
            );
            assert_eq!(imports.get(), 0);
            assert!(!publication.is_visible());
            assert_eq!(
                runtime
                    .provider(LEFT.service(), View::default())
                    .await
                    .unwrap(),
                Some(old)
            );
            current.set(1);
            runtime.cutover(revision, batch).await.unwrap();
            assert_eq!(imports.get(), 1);
            assert!(publication.is_visible());
            assert_eq!(
                runtime
                    .provider(LEFT.service(), View::default())
                    .await
                    .unwrap(),
                Some(candidate)
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

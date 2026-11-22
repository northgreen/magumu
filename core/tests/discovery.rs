//! 批次发现以运行中的提供者身份为验收，不以接口存在替代原子行为
mod support;
use composition_core::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const LEFT: Key<u64> = Key::new("batch.left");
const RIGHT: Key<u64> = Key::new("batch.right");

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

fn change(key: ServiceKey, old: BindingId, candidate: BindingId) -> DiscoveryChange {
    DiscoveryChange {
        key,
        expected: Some(old),
        candidate,
        view: View::default(),
    }
}

#[tokio::test]
async fn discovery_batch_checks_revision_epoch_and_switches_all_slots_without_factory_replay() {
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

//! 可选依赖环保持稳定阻塞，撤销环内提供者后恢复。
mod support;
use composition_core::*;
use support::*;

const A: Key<u8> = Key::new("optional.cycle.a");
const B: Key<u8> = Key::new("optional.cycle.b");

fn cyclic(output: Key<u8>, dependency: Key<u8>) -> Component {
    component(
        "cyclic",
        ComponentSpec::new()
            .provide(output)
            .inject_optional(dependency),
        move |ctx| async move { ctx.provide(output, 1).await },
    )
}

fn assert_cycle(snapshot: &Snapshot, ids: &[FiberId]) {
    for id in ids {
        let status = snapshot.get(*id).unwrap();
        assert_eq!(status.state, FiberState::Inactive);
        assert!(status.blockers.iter().any(|blocker| {
            matches!(blocker, Blocker::DependencyCycle(cycle)
                if ids.iter().all(|id| cycle.contains(id)))
        }));
        assert!(status.blockers.iter().all(|blocker| {
            !matches!(blocker, Blocker::MissingDependencies(_))
        }));
    }
}

#[tokio::test]
async fn optional_self_cycle_is_stably_blocked() {
    let rt = Runtime::new();
    let id = rt.insert(cyclic(A, A), View::default()).await.unwrap();
    let snapshot = settled(&rt).await;
    assert_cycle(&snapshot, &[id]);
    assert_eq!(snapshot, settled(&rt).await);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn late_optional_cycle_drains_and_recovers_after_retirement() {
    let rt = Runtime::new();
    let a = rt.insert(cyclic(A, B), View::default()).await.unwrap();
    assert_eq!(settled(&rt).await.get(a).unwrap().state, FiberState::Active);
    let b = rt.insert(cyclic(B, A), View::default()).await.unwrap();
    let snapshot = settled(&rt).await;
    assert_cycle(&snapshot, &[a, b]);
    assert_eq!(snapshot, settled(&rt).await);
    rt.retire(b).await.unwrap();
    let snapshot = settled(&rt).await;
    assert_eq!(snapshot.get(a).unwrap().state, FiberState::Active);
    assert!(snapshot.get(a).unwrap().dependencies.is_empty());
    assert_eq!(snapshot.get(a).unwrap().epoch, 2);
    rt.shutdown().await.unwrap();
}

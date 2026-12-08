//! 父代次重激活前回收旧子树和服务预留，防止新一代工厂碰到旧槽冲突
mod support;
use composition_core::*;
use std::sync::{Arc, Mutex};
use support::*;

#[tokio::test]
async fn parent_reactivation_reclaims_old_child_reservations() {
    const CHILD: Key<u8> = Key::new("owned.child");
    let rt = Runtime::new();
    let registry = Registry::default();
    let p = rt
        .insert(provider("provider", registry.clone()), View::default())
        .await
        .unwrap();
    let ids = Arc::new(Mutex::new(Vec::new()));
    let saved = ids.clone();
    let parent = rt
        .insert(
            component("parent", ComponentSpec::new().inject(KEY), move |ctx| {
                let saved = saved.clone();
                async move {
                    let child = ctx
                        .spawn(
                            component(
                                "child",
                                ComponentSpec::new().provide(CHILD),
                                |ctx| async move { ctx.provide(CHILD, 1).await },
                            ),
                            ctx.view(),
                        )
                        .await?;
                    saved.lock().unwrap().push(child);
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    rt.revise(p, provider("replacement", registry), View::default())
        .await
        .unwrap();
    let s = settled(&rt).await;
    let children = ids.lock().unwrap().clone();
    assert_eq!(children.len(), 2);
    assert_ne!(children[0], children[1]);
    assert!(s.get(children[0]).is_none());
    assert_eq!(s.get(children[1]).unwrap().state, FiberState::Active);
    assert_eq!(s.get(parent).unwrap().epoch, 2);
    rt.shutdown().await.unwrap();
}

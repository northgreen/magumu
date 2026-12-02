//! 未提交译文只供所属候选验证；旧回执无法撤掉已切换的同名资源。
use super::{
    tests::{query, reader, registration},
    *,
};
use composition_compat::component_interface;
use composition_host::{Application, Component, Scope};

#[derive(Component)]
struct Probe {}

#[component_interface(
    namespace = "test",
    name = "locale_publication",
    version = 1
)]
impl Probe {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn staged_resources_stay_private_until_atomic_cutover() {
    tokio::task::LocalSet::new()
        .run_until(verify_publication())
        .await;
}

async fn verify_publication() {
    let app = Application::new();
    app.start().await.unwrap();
    let root = app.scope_root("locale.root", vec![]).await.unwrap();
    let (changes, _) = tokio::sync::watch::channel(0);
    install(&app, &root.context(), changes).await.unwrap();
    let old_scope = app
        .scope_root("locale.old", vec![INTERFACE.into()])
        .await
        .unwrap();
    let old_service = app
        .install_in::<Probe>(&old_scope.context(), ProbeInputs {})
        .await
        .unwrap();
    let old_client = reader(&old_scope).await;
    old_client
        .register(registration("plugin", "label = OLD\n"))
        .await
        .unwrap()
        .unwrap();
    let consumer = app
        .scope_root("locale.read", vec![INTERFACE.into()])
        .await
        .unwrap();
    let public = reader(&consumer).await;
    let key = app
        .interfaces()
        .service_key("test.locale_publication/v1")
        .unwrap();
    let old = app
        .provider("test.locale_publication/v1")
        .await
        .unwrap()
        .unwrap();

    let (failed, _) = candidate(&app, key, old, &old_scope).await;
    let failed_client = reader(&failed).await;
    failed_client
        .register(registration("plugin", "label = FAILED\n"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        failed_client
            .format(query("plugin", "label"))
            .await
            .unwrap()
            .unwrap()
            .text,
        "FAILED"
    );
    assert_eq!(
        public
            .format(query("plugin", "label"))
            .await
            .unwrap()
            .unwrap()
            .text,
        "OLD"
    );
    failed.close().await.unwrap();
    assert_eq!(
        public
            .format(query("plugin", "label"))
            .await
            .unwrap()
            .unwrap()
            .text,
        "OLD"
    );

    let (next, staging) = candidate(&app, key, old, &old_scope).await;
    let candidate_service = app
        .install_in::<Probe>(&next.context(), ProbeInputs {})
        .await
        .unwrap();
    let next_client = reader(&next).await;
    next_client
        .register(registration("plugin", "label = NEW\n"))
        .await
        .unwrap()
        .unwrap();
    let candidate =
        app.runtime().provider(key, staging).await.unwrap().unwrap();
    let revision = app.runtime().discovery_revision().await.unwrap();
    app.runtime()
        .cutover(
            revision,
            vec![composition_core::DiscoveryChange {
                key,
                expected: Some(old),
                candidate,
                view: composition_core::View::default(),
            }],
        )
        .await
        .unwrap();
    assert_eq!(
        public
            .format(query("plugin", "label"))
            .await
            .unwrap()
            .unwrap()
            .text,
        "NEW"
    );
    drop(old_service);
    old_scope.close().await.unwrap();
    assert_eq!(
        public
            .format(query("plugin", "label"))
            .await
            .unwrap()
            .unwrap()
            .text,
        "NEW"
    );
    drop(candidate_service);
    next.close().await.unwrap();
    consumer.close().await.unwrap();
    root.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn candidate(
    app: &Application,
    key: composition_core::ServiceKey,
    old: composition_core::BindingId,
    old_scope: &Scope,
) -> (Scope, composition_core::View) {
    let view = composition_core::View::default()
        .isolate_service(key, composition_core::RealmId::new())
        .stage_publication(vec![old, old_scope.context().identity()]);
    let scope = app
        .scope_view("locale.candidate", vec![INTERFACE.into()], view.clone())
        .await
        .unwrap();
    (scope, view)
}

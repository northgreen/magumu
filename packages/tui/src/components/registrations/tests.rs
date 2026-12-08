//! 候选注册在提交前不可见；失败与旧undo均不能破坏仍有效的注册
use super::*;
use composition_compat::component_interface;
use composition_host::{Application, Component};

#[derive(Clone)]
struct Item {
    owner: BindingId,
    label: &'static str,
}
impl OwnedRegistration for Item {
    fn identity(&self) -> BindingId {
        self.owner
    }
}
#[derive(Component)]
struct Probe {}
#[component_interface(namespace = "test", name = "publication", version = 1)]
impl Probe {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn failed_candidate_stays_private_and_cutover_survives_old_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(check_publication())
        .await;
}
async fn check_publication() {
    let app = Application::new();
    app.start().await.unwrap();
    let owner = app.scope_root("old.registration", vec![]).await.unwrap();
    let old_service = app
        .install_in::<Probe>(&owner.context(), ProbeInputs {})
        .await
        .unwrap();
    let key = app.interfaces().service_key("test.publication/v1").unwrap();
    let old = app.provider("test.publication/v1").await.unwrap().unwrap();
    let staging = composition_core::View::default()
        .isolate_service(key, composition_core::RealmId::new())
        .stage_publication(vec![old, owner.context().identity()]);
    let scope = app
        .scope_view("candidate.registration", vec![], staging.clone())
        .await
        .unwrap();
    let candidate_service = app
        .install_in::<Probe>(&scope.context(), ProbeInputs {})
        .await
        .unwrap();
    let directory = Registrations::default();
    let name = "action".to_owned();
    let item = |owner, label| Item { owner, label };
    directory
        .insert(
            name.clone(),
            item(owner.context().identity(), "old"),
            &owner.context(),
        )
        .unwrap();
    assert!(directory.can_replace(&name, &scope.context()));
    directory
        .insert(
            name.clone(),
            item(scope.context().identity(), "failed"),
            &scope.context(),
        )
        .unwrap();
    assert_eq!(directory.borrow()[&name].label, "old");
    assert_eq!(
        directory
            .owned(&name, scope.context().identity())
            .unwrap()
            .label,
        "failed"
    );
    assert!(!directory.remove_owned(&name, scope.context().identity()));
    assert_eq!(directory.borrow()[&name].label, "old");

    directory
        .insert(
            name.clone(),
            item(scope.context().identity(), "new"),
            &scope.context(),
        )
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
    assert_eq!(directory.borrow()[&name].label, "new");
    assert!(!directory.remove_owned(&name, owner.context().identity()));
    assert_eq!(directory.borrow()[&name].label, "new");
    drop((directory, old_service, candidate_service));
    scope.close().await.unwrap();
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

use super::*;
use std::collections::BTreeMap;

#[tokio::test]
async fn revoked_cached_binding_is_rechecked_before_next_read() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            let model: Rc<dyn Model> = Rc::new(DemoModel);
            let client = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                BTreeMap::from([("demo".into(), model)]),
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .runtime;
            let before = client.snapshot().await.unwrap();
            let grant = composition_compat::CapabilityGrant::default();
            let directory = application.interfaces();
            let directory = directory.guarded(grant.clone()).unwrap();
            let (held, caller, previous) = {
                let mut slot = client.snapshot_reader.session.lock().await;
                let session = slot.as_mut().unwrap();
                let object = session.object.clone();
                directory
                    .grant_capability("reader-test".into(), object)
                    .unwrap();
                let held = directory.capability("reader-test").unwrap();
                let caller = session.scope.context();
                session.object = held.clone();
                let object = held.clone();
                let context = caller.clone();
                let service = CoordinatorServiceClient::new(object, context);
                session.service = service.unwrap();
                (held, caller, session.scope.id())
            };

            // 已绑定的真实对象同步拒绝撤权，不能用缓存的允许结论继续读取。
            grant.revoke();
            assert!(matches!(
                held.invoke(&caller, "snapshot", vec![]).await,
                Err(composition_compat::Error::CapabilityRevoked)
            ));
            // 可信宿主沿原权威重新发现；旧委托对象始终保持撤权状态。
            let after = client.snapshot().await.unwrap();
            assert_eq!(after.sequence, before.sequence);
            let slot = client.snapshot_reader.session.lock().await;
            assert_ne!(slot.as_ref().unwrap().scope.id(), previous);
            drop(slot);
            assert!(matches!(
                held.check_grants(),
                Err(composition_compat::Error::CapabilityRevoked)
            ));
            drop(held);
            drop(directory);
            drop(caller);

            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

//! 只读会话复用、实际caller归属、门面重绑定和根清理的行为门禁。
use magumu_run_controller::*;
use std::{collections::BTreeMap, rc::Rc};

fn start_client(application: &Application) -> Client {
    start_in_application(
        application.clone(),
        AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client
}

#[tokio::test]
async fn reader_reuses_scope_and_rebinds_after_actual_facade_replacement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 准备：真实Application、Actor与门面，无外部IO或用户状态。
            let application = Application::new();
            let client = start_client(&application);
            let initial = client.snapshot().await.unwrap();
            let engine = application
                .provider("agent.coordinator_engine/v5")
                .await
                .unwrap();
            let reader = reader_id(&application).await;
            let facade = application
                .provider(components::coordinator::INTERFACE)
                .await
                .unwrap();

            // 触发与断言：克隆共享会话；多次读取没有逐次挂载新Fiber。
            for _ in 0..8 {
                assert_eq!(
                    client.clone().snapshot().await.unwrap().sequence,
                    initial.sequence
                );
                assert_eq!(reader_id(&application).await, reader);
            }
            application.recover_authority("coordinator").await.unwrap();
            assert_ne!(
                application
                    .provider(components::coordinator::INTERFACE)
                    .await
                    .unwrap(),
                facade
            );
            let after = client.snapshot().await.unwrap();
            assert_eq!(after.sequence, initial.sequence);
            assert_ne!(reader_id(&application).await, reader);
            assert_eq!(
                application
                    .provider("agent.coordinator_engine/v5")
                    .await
                    .unwrap(),
                engine
            );
            assert!(application.status().await.unwrap().get(reader).is_none());

            // 回收：Client关闭显式释放会话，Actor和根端点全部排空。
            client.shutdown().await.unwrap();
            assert!(client.snapshot().await.is_err());
            assert!(
                application
                    .status()
                    .await
                    .unwrap()
                    .fibers
                    .iter()
                    .all(|f| f.name != "coordinator.snapshot.reader")
            );
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn managed_snapshot_preserves_caller_and_root_shutdown_drains_reader() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let client = start_client(&application);
            let caller = application
                .scope_root("managed-snapshot-caller", vec![])
                .await
                .unwrap();

            // 组件内查询保留原短Scope路径，不能创建可信根会话。
            composition_compat::in_context(caller.context(), client.snapshot())
                .await
                .unwrap();
            assert!(
                application
                    .status()
                    .await
                    .unwrap()
                    .fibers
                    .iter()
                    .all(|f| f.name != "coordinator.snapshot.reader")
            );
            caller.close().await.unwrap();

            // 可信入口创建会话后，直接关Application也须回收其绑定。
            client.snapshot().await.unwrap();
            reader_id(&application).await;
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
            assert!(client.snapshot().await.is_err());
        })
        .await;
}

async fn reader_id(application: &Application) -> composition_core::FiberId {
    let status = application.status().await.unwrap();
    let readers = status
        .fibers
        .iter()
        .filter(|fiber| fiber.name == "coordinator.snapshot.reader")
        .collect::<Vec<_>>();
    assert_eq!(readers.len(), 1);
    readers[0].id
}

//! 连接级代理仍使用原 Actor，关闭唤醒长轮询并保留明确业务错误。
use composition_compat::ExportObject;
use magumu_run_controller::{
    AgentSettings, Application, Command, Journal, Model, ScriptedModel,
    Snapshot, Tools, module_capabilities::coordinator, start_in_application,
};
use magumu_session_api::module_capabilities::coordinator::{
    Coordinator, CoordinatorClient, CoordinatorSession,
    CoordinatorSessionClient,
};
use std::{collections::BTreeMap, rc::Rc, time::Duration};

#[tokio::test(flavor = "current_thread")]
async fn connection_uses_real_coordinator_and_closes_pending_waits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let client = start(&app);
            client.snapshot().await.unwrap();
            coordinator::install(&app, client.clone()).await.unwrap();
            let name = Coordinator::interface_id().key();
            let owner = app
                .scope_root("acp-connection", vec![name.clone()])
                .await
                .unwrap();
            let object = owner.require(&name).await.unwrap();
            assert_eq!(
                object.contract().fingerprint().unwrap(),
                Coordinator::contract().fingerprint().unwrap(),
            );
            let factory =
                CoordinatorClient::new(object, owner.context()).unwrap();
            let session = factory.open().await.unwrap();
            assert_eq!(
                session.object.contract().fingerprint().unwrap(),
                CoordinatorSession::contract().fingerprint().unwrap(),
            );
            let session =
                CoordinatorSessionClient::new(session.object, owner.context())
                    .unwrap();
            let agent = session
                .command(Command::CreateAgent {
                    name: "ACP".into(),
                    role: "reviewer".into(),
                    model: "".into(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap()
                .unwrap();
            assert!(
                client.snapshot().await.unwrap().agents.contains_key(&agent),
                "能力调用必须落到原 Actor 的真实身份表"
            );
            session.durable().await.unwrap().unwrap();
            assert!(!session.agent_busy(agent).await.unwrap().unwrap());
            assert!(
                client
                    .durable_snapshot()
                    .await
                    .unwrap()
                    .agents
                    .contains_key(&agent)
            );

            let turn = session
                .command(Command::SendMessage {
                    agent,
                    text: "读取本连接的轮次".into(),
                    blocks: vec![],
                })
                .await
                .unwrap()
                .unwrap();
            let projection = session
                .prompt_turn(agent, turn, None)
                .await
                .unwrap()
                .unwrap()
                .expect("已有轮次必须返回投影");
            assert!(
                session
                    .prompt_turn(agent, turn, Some(u64::MAX))
                    .await
                    .unwrap()
                    .unwrap()
                    .is_none(),
                "水位未推进时不应再次传输轮次"
            );
            assert!(projection.sequence > 0);

            let foreign = factory.open().await.unwrap();
            let foreign =
                CoordinatorSessionClient::new(foreign.object, owner.context())
                    .unwrap();
            for result in [
                foreign.agent_busy(agent).await.unwrap().map(|_| ()),
                foreign
                    .prompt_turn(agent, turn, None)
                    .await
                    .unwrap()
                    .map(|_| ()),
            ] {
                assert!(matches!(
                    result,
                    Err(magumu_run_controller::Error::PermissionDenied(_))
                ));
            }
            foreign.close().await.unwrap().unwrap();
            drop(foreign);

            let waiting = session.clone();
            let pending =
                tokio::task::spawn_local(
                    async move { waiting.cancelled().await },
                );
            session.close().await.unwrap().unwrap();
            tokio::time::timeout(Duration::from_secs(2), pending)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(matches!(
                session.agent_busy(agent).await.unwrap(),
                Err(magumu_run_controller::Error::Cancelled)
            ));
            assert!(matches!(
                session
                    .command(Command::CancelCurrent { agent })
                    .await
                    .unwrap(),
                Err(magumu_run_controller::Error::Cancelled)
            ));
            let final_session = factory.open().await.unwrap();
            let final_session = CoordinatorSessionClient::new(
                final_session.object,
                owner.context(),
            )
            .unwrap();
            final_session
                .command(Command::CreateAgent {
                    name: "父关闭连接".into(),
                    role: "reviewer".into(),
                    model: "".into(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap()
                .unwrap();
            assert!(client.shutdown_result().is_none());
            client.shutdown().await.unwrap();
            assert!(matches!(client.shutdown_result(), Some(Ok(()))));
            drop(final_session);
            drop(session);
            drop(factory);
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
fn start(app: &Application) -> magumu_run_controller::ActorClient {
    let models = BTreeMap::from([(
        "fixture/model".into(),
        Rc::new(ScriptedModel(Default::default())) as Rc<dyn Model>,
    )]);
    let mut config = AgentSettings::demo();
    config.default_model = Some("fixture/model".into());
    start_in_application(
        app.clone(),
        config,
        models,
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .runtime
}

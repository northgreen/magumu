//! 官方 SDK 对端与真实 Coordinator/Run/Journal 的本地合同测试。
use acp::v1::schema::*;
use agent_client_protocol as acp;
mod common;
use magumu_run_controller::{ModelEvent, ScriptedModel};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

// 各用例都观测进程级映射；连接重叠行为仍在单个用例内部验收。
static MODULE_PROCESS: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

struct ObservedInput {
    stream: tokio::io::ReadHalf<tokio::io::DuplexStream>,
    ready: Arc<tokio::sync::Notify>,
}
impl tokio::io::AsyncRead for ObservedInput {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.ready.notify_one();
        std::pin::Pin::new(&mut self.stream).poll_read(cx, buffer)
    }
}

#[tokio::test]
async fn parent_shutdown_drains_real_module_waiting_on_silent_transport() {
    let _modules = MODULE_PROCESS.lock().await;
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = magumu_run_controller::Application::new();
            app.start().await.unwrap();
            let client = magumu_run_controller::start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::new(),
                magumu_run_controller::Tools::in_application(app.clone()),
                magumu_run_controller::Journal::memory(),
                magumu_run_controller::Snapshot::default(),
            )
            .map(|started| started.runtime)
            .unwrap();
            client.snapshot().await.unwrap();
            let ready = Arc::new(tokio::sync::Notify::new());
            let (host, peer) = tokio::io::duplex(65536);
            let (stream, write) = tokio::io::split(host);
            let reader = ObservedInput {
                stream,
                ready: ready.clone(),
            };
            let serve = magumu_acp::serve(
                client,
                root.path().into(),
                "implementer".into(),
                "test".into(),
                (reader, write),
                common::module(),
            );
            let close = async {
                // 等真实DLL已到达宿主IO读取边缘，保持对端打开且完全静默。
                ready.notified().await;
                app.shutdown().await
            };
            let (_served, closed) =
                tokio::time::timeout(Duration::from_secs(10), async {
                    tokio::join!(serve, close)
                })
                .await
                .unwrap();
            closed.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
            #[cfg(target_os = "linux")]
            tokio::time::timeout(Duration::from_secs(5), async {
                while std::fs::read_to_string("/proc/self/maps")
                    .unwrap()
                    .contains("composition-module-")
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            drop(peer);
        })
        .await;
}

#[tokio::test]
async fn overlapping_modules_keep_connection_local_publications() {
    let _modules = MODULE_PROCESS.lock().await;
    use magumu_acp_protocol::ByteTransport;
    use magumu_run_controller::module_capabilities::coordinator::{
        self, CoordinatorClient,
    };
    use tokio_util::compat::{
        TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt,
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = magumu_run_controller::Application::new();
            app.start().await.unwrap();
            let client = magumu_run_controller::start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::new(),
                magumu_run_controller::Tools::in_application(app.clone()),
                magumu_run_controller::Journal::memory(),
                magumu_run_controller::Snapshot::default(),
            )
            .map(|started| started.runtime)
            .unwrap();
            client.snapshot().await.unwrap();
            magumu_acp::backend::install(&app, &BTreeMap::new())
                .await
                .unwrap();
            coordinator::install(&app, client.clone()).await.unwrap();
            let scope = app
                .scope_root(
                    "coordinator-owner",
                    vec!["agent.module_coordinator/v2".into()],
                )
                .await
                .unwrap();
            let coordinator = CoordinatorClient::new(
                scope.require("agent.module_coordinator/v2").await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let session = coordinator.open().await.unwrap();
            let module = common::module();
            let (a, b) = tokio::join!(
                magumu_acp::loader::Loaded::open(&app, &module),
                magumu_acp::loader::Loaded::open(&app, &module)
            );
            let (a, b) = (a.unwrap(), b.unwrap());
            a.close().await.unwrap();
            let (host, peer) = tokio::io::duplex(65536);
            let (read, write) = tokio::io::split(host);
            let endpoint = magumu_acp::endpoint::Endpoint::streams(
                &app,
                Box::pin(read),
                Box::pin(write),
            );
            let (read, write) = tokio::io::split(peer);
            let counterpart = acp::Client.v1().connect_with(
                acp::ByteStreams::new(write.compat_write(), read.compat()),
                async |cx| {
                    cx.send_request(InitializeRequest::new(
                        acp::schema::ProtocolVersion::V1,
                    ))
                    .block_task()
                    .await?;
                    Ok(())
                },
            );
            let served = b.client.serve(
                b.transport(endpoint.clone()).unwrap(),
                composition_compat::portable::ServiceRef::new(session.object)
                    .unwrap(),
                root.path().to_owned().into(),
                "implementer".into(),
                "test".into(),
            );
            let (served, connected) =
                tokio::time::timeout(Duration::from_secs(10), async {
                    tokio::join!(served, counterpart)
                })
                .await
                .unwrap();
            served.unwrap().unwrap();
            connected.unwrap();
            endpoint.close().await.unwrap();
            b.close().await.unwrap();
            scope.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn sdk_prompt_streams_real_run_and_isolates_workspace_and_session() {
    let _modules = MODULE_PROCESS.lock().await;
    tokio::task::LocalSet::new()
        .run_until(async {
            for _ in 0..8 {
                tokio::time::timeout(Duration::from_secs(30), scenario())
                    .await
                    .unwrap();
            }
        })
        .await;
}

async fn scenario() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("proof.txt"), "local proof").unwrap();
    let application = magumu_run_controller::Application::new();
    application.start().await.unwrap();
    let tools =
        magumu_run_controller::Tools::in_application(application.clone());
    let _registrations = tools.builtins().unwrap();
    let model = Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
        Ok(vec![
            ModelEvent::Call(magumu_run_controller::ToolCall {
                id: "read".into(),
                name: "fs.read".into(),
                arguments: serde_json::json!({"path":"proof.txt"}),
            }),
            ModelEvent::Finished,
        ]),
        Ok(vec![
            ModelEvent::Text("ACP真实回复".into()),
            ModelEvent::Finished,
        ]),
    ])))) as Rc<dyn magumu_run_controller::Model>;
    let journal_path = root.path().join("journal.jsonl");
    let (journal, snapshot) =
        magumu_run_controller::Journal::open(&journal_path).unwrap();
    let client = magumu_run_controller::start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("test".into(), model)]),
        tools,
        journal,
        snapshot,
    )
    .map(|started| started.runtime)
    .unwrap();
    use tokio_util::compat::{
        TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt,
    };
    let (agent_pipe, client_pipe) = tokio::io::duplex(65536);
    let agent_transport = tokio::io::split(agent_pipe);
    let (read, write) = tokio::io::split(client_pipe);
    let client_transport =
        acp::ByteStreams::new(write.compat_write(), read.compat());
    let updates = Arc::new(Mutex::new(Vec::new()));
    let capture = updates.clone();
    let path = root.path().to_path_buf();
    let outside = outside.path().to_path_buf();
    let counterpart = acp::Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                capture.lock().unwrap().push(notification.update);
                Ok(())
            },
            acp::on_receive_notification!(),
        )
        .connect_with(client_transport, async move |cx| {
            // Before initialize, creating a session is rejected.
            assert!(
                cx.send_request(NewSessionRequest::new(path.clone()))
                    .block_task()
                    .await
                    .is_err()
            );
            let initialize = cx
                .send_request(InitializeRequest::new(
                    acp::schema::ProtocolVersion::V1,
                ))
                .block_task()
                .await?;
            assert!(!initialize.agent_capabilities.load_session);
            assert!(
                cx.send_request(NewSessionRequest::new(outside))
                    .block_task()
                    .await
                    .is_err()
            );
            assert!(
                cx.send_request(PromptRequest::new("foreign", vec![]))
                    .block_task()
                    .await
                    .is_err()
            );
            let session = cx
                .send_request(NewSessionRequest::new(path))
                .block_task()
                .await?
                .session_id;
            let response = cx
                .send_request(PromptRequest::new(
                    session,
                    vec![ContentBlock::Text(TextContent::new(
                        "读取proof.txt并回答",
                    ))],
                ))
                .block_task()
                .await?;
            assert_eq!(response.stop_reason, StopReason::EndTurn);
            Ok(())
        });
    let provider = magumu_acp::serve(
        client.clone(),
        root.path().into(),
        "implementer".into(),
        "test".into(),
        agent_transport,
        common::module(),
    );
    let (served, connected) = tokio::join!(provider, counterpart);
    let image = served.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while image.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(!image.exists());
    #[cfg(target_os = "linux")]
    assert!(
        !std::fs::read_to_string("/proc/self/maps")
            .unwrap()
            .contains(image.to_str().unwrap())
    );
    connected.unwrap();
    let snapshot = client.durable_snapshot().await.unwrap();
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.tools.len(), 1);
    assert_eq!(snapshot.tools[0].name, "fs.read");
    assert!(
        snapshot
            .agents
            .values()
            .all(|agent| agent.current.is_none())
    );
    {
        let updates = updates.lock().unwrap();
        assert!(updates.iter().any(|update| matches!(update,
        SessionUpdate::AgentMessageChunk(chunk)
            if matches!(&chunk.content, ContentBlock::Text(text)
                if text.text == "ACP真实回复"))));
        assert!(
            updates
                .iter()
                .any(|update| matches!(update, SessionUpdate::ToolCall(_)))
        );
    }
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    let (_journal, recovered) =
        magumu_run_controller::Journal::open(&journal_path).unwrap();
    assert_eq!(recovered.runs.len(), 1);
    assert!(recovered.sessions.values().any(|session| {
        session
            .messages
            .iter()
            .any(|message| message.content == "ACP真实回复")
    }));
}

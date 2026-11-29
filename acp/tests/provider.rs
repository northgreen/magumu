//! 官方 SDK 对端与真实 Coordinator/Run/Journal 的本地合同测试。
use acp::v1::schema::*;
use agent_client_protocol as acp;
use magumu_agent::{ModelEvent, ScriptedModel};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

#[tokio::test]
async fn sdk_prompt_streams_real_run_and_isolates_workspace_and_session() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(30), scenario())
                .await
                .unwrap();
        })
        .await;
}

async fn scenario() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("proof.txt"), "local proof").unwrap();
    let application = magumu_agent::Application::new();
    application.start().await.unwrap();
    let tools = magumu_agent::Tools::in_application(application.clone());
    let _registrations = tools.builtins().unwrap();
    let model = Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
        Ok(vec![
            ModelEvent::Call(magumu_agent::ToolCall {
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
    ])))) as Rc<dyn magumu_agent::Model>;
    let journal_path = root.path().join("journal.jsonl");
    let (journal, snapshot) = magumu_agent::Journal::open(&journal_path).unwrap();
    let client = magumu_agent::start_in_application(
        application.clone(),
        magumu_agent::Config::demo(),
        BTreeMap::from([("test".into(), model)]),
        tools,
        journal,
        snapshot,
    )
    .unwrap();
    let (agent_transport, client_transport) = acp::Channel::duplex();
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
                .send_request(InitializeRequest::new(acp::schema::ProtocolVersion::V1))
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
                    vec![ContentBlock::Text(TextContent::new("读取proof.txt并回答"))],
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
    );
    let (served, connected) = tokio::join!(provider, counterpart);
    served.unwrap();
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
    let (_journal, recovered) = magumu_agent::Journal::open(&journal_path).unwrap();
    assert_eq!(recovered.runs.len(), 1);
    assert!(recovered.sessions.values().any(|session| {
        session
            .messages
            .iter()
            .any(|message| message.content == "ACP真实回复")
    }));
}

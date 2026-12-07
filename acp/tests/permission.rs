//! 拒绝与 session/cancel 均须结束真实执行，文件保持原样。
use acp::v1::schema::StopReason;
use acp::v1::schema::*;
use agent_client_protocol as acp;
mod common;
use magumu_run_controller::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

#[tokio::test]
async fn deny_and_cancel_pending_permission_drain_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 独立连接重复触发通知和Prompt并发取消，保持原终态/回收断言。
            for cancel in [false, true, true, true, true] {
                tokio::time::timeout(Duration::from_secs(20), scenario(cancel))
                    .await
                    .unwrap();
            }
        })
        .await;
}

async fn scenario(cancel: bool) {
    let root = tempfile::tempdir().unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let tools = Tools::in_application(application.clone());
    let _registrations = tools.builtins().unwrap();
    let model =
        Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
            ModelEvent::Call(magumu_run_controller::ToolCall {
                id: "write".into(),
                name: "fs.patch".into(),
                arguments: serde_json::json!({
                    "path":"forbidden", "expected":"", "replacement":"bad",
                }),
            }),
            ModelEvent::Finished,
        ])])))) as Rc<dyn Model>;
    let client = start_in_application(
        application.clone(),
        AgentSettings::demo(),
        BTreeMap::from([("test".into(), model)]),
        tools,
        Journal::memory(),
        Snapshot::default(),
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
    let permissions = Arc::new(AtomicUsize::new(0));
    let count = permissions.clone();
    let path = root.path().to_path_buf();
    let counterpart = acp::Client
        .v1()
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, cx| {
                count.fetch_add(1, Ordering::SeqCst);
                if cancel {
                    cx.send_notification(CancelNotification::new(
                        request.session_id,
                    ))?;
                    // The provider must wake its permission wait immediately.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    ))
                } else {
                    responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(
                            SelectedPermissionOutcome::new("deny"),
                        ),
                    ))
                }
            },
            acp::on_receive_request!(),
        )
        .connect_with(client_transport, async move |cx| {
            cx.send_request(InitializeRequest::new(
                acp::schema::ProtocolVersion::V1,
            ))
            .block_task()
            .await?;
            let session = cx
                .send_request(NewSessionRequest::new(path))
                .block_task()
                .await?
                .session_id;
            let response = cx
                .send_request(PromptRequest::new(
                    session,
                    vec![acp::v1::schema::ContentBlock::Text(
                        TextContent::new("write"),
                    )],
                ))
                .block_task()
                .await;
            if cancel {
                assert_eq!(response?.stop_reason, StopReason::Cancelled);
            } else {
                assert_eq!(response?.stop_reason, StopReason::EndTurn);
            }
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
    served.unwrap();
    connected.unwrap();
    assert_eq!(permissions.load(Ordering::SeqCst), 1);
    assert!(!root.path().join("forbidden").exists());
    let snapshot = client.durable_snapshot().await.unwrap();
    assert!(
        snapshot
            .agents
            .values()
            .all(|agent| agent.current.is_none())
    );
    assert!(
        snapshot
            .interactions
            .values()
            .all(|interaction| interaction.expired
                || interaction.answer.is_some())
    );
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}

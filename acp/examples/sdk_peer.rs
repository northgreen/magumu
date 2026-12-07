//! 独立官方 SDK stdio Agent；仅服务临时测试目录，无模型或网络。
use agent_client_protocol::{self as acp, v1::schema::*};
use std::{path::PathBuf, sync::Arc};
use tokio_util::{
    compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt},
    sync::CancellationToken,
};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    tokio::task::LocalSet::new().run_until(run()).await.unwrap();
}
async fn run() -> acp::Result<()> {
    let root = PathBuf::from(std::env::args_os().nth(1).expect("test root"));
    let mode = std::env::args().nth(2).expect("test mode");
    assert!(std::env::var_os("HOME").is_none());
    std::fs::write(root.join("remote-pid"), std::process::id().to_string())
        .unwrap();
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let root = Arc::new(root);
    let prompt_root = root.clone();
    acp::Agent
        .v1()
        .on_receive_request(
            async move |_: InitializeRequest, responder, _| {
                responder.respond(
                    InitializeResponse::new(acp::schema::ProtocolVersion::V1)
                        .agent_capabilities(
                            AgentCapabilities::new().prompt_capabilities(
                                PromptCapabilities::new().image(true),
                            ),
                        ),
                )
            },
            acp::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, _| {
                assert_eq!(request.cwd, *root);
                responder.respond(NewSessionResponse::new("official"))
            },
            acp::on_receive_request!(),
        )
        .on_receive_notification(
            async move |_: CancelNotification, _| {
                cancel.cancel();
                Ok(())
            },
            acp::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, cx| {
                let root = prompt_root.clone();
                let mode = mode.clone();
                let stop = stop.clone();
                let peer = cx.clone();
                cx.spawn(async move {
                    std::fs::write(
                        root.join("received"),
                        serde_json::to_vec(&request).unwrap(),
                    )
                    .unwrap();
                    if mode == "eof" {
                        std::process::exit(17);
                    }
                    peer.send_notification(SessionNotification::new(
                        request.session_id.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(
                            ContentBlock::Text(TextContent::new(
                                "official-prefix",
                            )),
                        )),
                    ))?;
                    let permission = RequestPermissionRequest::new(
                        request.session_id.clone(),
                        ToolCallUpdate::new(
                            "operation",
                            ToolCallUpdateFields::default()
                                .kind(ToolKind::Execute)
                                .raw_input(
                                    serde_json::json!({"command":"official"}),
                                ),
                        ),
                        vec![
                            PermissionOption::new(
                                "allow",
                                "允许",
                                PermissionOptionKind::AllowOnce,
                            ),
                            PermissionOption::new(
                                "deny",
                                "拒绝",
                                PermissionOptionKind::RejectOnce,
                            ),
                        ],
                    );
                    let outcome = peer
                        .send_request(permission)
                        .block_task()
                        .await?
                        .outcome;
                    std::fs::write(
                        root.join("permission-outcome"),
                        serde_json::to_vec(&outcome).unwrap(),
                    )
                    .unwrap();
                    if matches!(outcome, RequestPermissionOutcome::Cancelled) {
                        stop.cancelled().await;
                        return responder.respond(PromptResponse::new(
                            StopReason::Cancelled,
                        ));
                    }
                    peer.send_notification(SessionNotification::new(
                        request.session_id.clone(),
                        SessionUpdate::ToolCall(
                            ToolCall::new("official-tool", "远端报告")
                                .status(ToolCallStatus::Completed),
                        ),
                    ))?;
                    peer.send_notification(SessionNotification::new(
                        request.session_id,
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(
                            ContentBlock::Text(TextContent::new(
                                "official-finished",
                            )),
                        )),
                    ))?;
                    responder.respond(PromptResponse::new(StopReason::EndTurn))
                })
            },
            acp::on_receive_request!(),
        )
        .connect_to(acp::ByteStreams::new(
            tokio::io::stdout().compat_write(),
            tokio::io::stdin().compat(),
        ))
        .await
}

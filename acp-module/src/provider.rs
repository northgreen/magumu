//! 无 TUI 的 v1 服务端；每条连接只拥有自己创建的会话。
use crate::bridge::Bridge;
use acp::v1::{ConnectionTo, schema::*};
use agent_client_protocol as acp;
use magumu_orchestration::{Command, Id};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

pub(crate) struct Session {
    pub agent: Id,
    pub busy: bool,
    pub cancel: CancellationToken,
}

pub(crate) struct State {
    pub bridge: Bridge,
    pub sessions: Mutex<HashMap<SessionId, Session>>,
    initialized: Mutex<bool>,
    root: PathBuf,
    role: String,
    model: String,
}

/// 传输可注入供独立协议对端合同测试使用。
pub(crate) async fn serve<T: acp::ConnectTo<acp::Agent>>(
    bridge: Bridge,
    workspace: PathBuf,
    role: String,
    model: String,
    transport: T,
) -> acp::Result<()> {
    let root = tokio::fs::canonicalize(workspace)
        .await
        .map_err(|_| acp::Error::invalid_params())?;
    let state = Arc::new(State {
        bridge,
        sessions: Mutex::new(HashMap::new()),
        initialized: Mutex::new(false),
        root,
        role,
        model,
    });
    run_connection(state, transport).await
}

async fn run_connection<T: acp::ConnectTo<acp::Agent>>(
    state: Arc<State>,
    transport: T,
) -> acp::Result<()> {
    let initialize = state.clone();
    let new_session = state.clone();
    let prompt = state.clone();
    acp::Agent
        .v1()
        .name("magumu")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _| {
                let result = initialize_connection(&initialize, request).await;
                responder.respond_with_result(result)
            },
            acp::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, _| {
                responder.respond_with_result(
                    create_session(&new_session, request).await,
                )
            },
            acp::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, cx| {
                let prompt = prompt.clone();
                // SDK dispatch must remain available for permission replies
                // and session/cancel while the real Run is executing.
                let peer = cx.clone();
                cx.spawn(async move {
                    responder.respond_with_result(
                        crate::prompt::prompt(&prompt, request, peer).await,
                    )
                })
            },
            acp::on_receive_request!(),
        )
        .on_receive_notification(
            async move |request: CancelNotification, _| {
                cancel_session(&state, request).await
            },
            acp::on_receive_notification!(),
        )
        .connect_to(transport)
        .await
}

async fn initialize_connection(
    state: &State,
    request: InitializeRequest,
) -> acp::Result<InitializeResponse> {
    let mut initialized = state.initialized.lock().await;
    if *initialized {
        return Err(acp::Error::invalid_request());
    }
    if request.protocol_version != acp::schema::ProtocolVersion::V1 {
        return Err(acp::Error::invalid_params());
    }
    *initialized = true;
    Ok(InitializeResponse::new(acp::schema::ProtocolVersion::V1)
        .agent_capabilities(
            AgentCapabilities::new()
                .prompt_capabilities(PromptCapabilities::new().image(true)),
        ))
}

async fn create_session(
    state: &State,
    request: NewSessionRequest,
) -> acp::Result<NewSessionResponse> {
    if !*state.initialized.lock().await || !request.mcp_servers.is_empty() {
        return Err(acp::Error::invalid_params());
    }
    let workspace = tokio::fs::canonicalize(request.cwd)
        .await
        .map_err(|_| acp::Error::invalid_params())?;
    if !workspace.starts_with(&state.root) {
        return Err(acp::Error::invalid_params());
    }
    let mut sessions = state.sessions.lock().await;
    if sessions.len() >= 64 {
        return Err(acp::Error::invalid_request());
    }
    let agent = state
        .bridge
        .command(Command::CreateAgent {
            name: "ACP".into(),
            role: state.role.clone(),
            model: state.model.clone(),
            workspace,
        })
        .await?;
    // IDs are connection-local, never accepted by a fresh connection.
    let id = SessionId::new(format!("magumu-{agent}"));
    sessions.insert(
        id.clone(),
        Session {
            agent,
            busy: false,
            cancel: CancellationToken::new(),
        },
    );
    Ok(NewSessionResponse::new(id))
}

async fn cancel_session(
    state: &State,
    request: CancelNotification,
) -> acp::Result<()> {
    let sessions = state.sessions.lock().await;
    let session = sessions
        .get(&request.session_id)
        .ok_or_else(acp::Error::invalid_params)?;
    // Wake the prompt's permission select before requesting Run cancellation.
    session.cancel.cancel();
    let agent = session.agent;
    drop(sessions);
    state.bridge.cancel_current(agent).await?;
    Ok(())
}

pub(crate) type Peer = ConnectionTo<acp::Client>;

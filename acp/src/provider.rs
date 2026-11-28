//! 无 TUI 的 v1 服务端；每条连接只拥有自己创建的会话。
use crate::bridge::Bridge;
use acp::v1::{ConnectionTo, schema::*};
use agent_client_protocol as acp;
use magumu_agent::{Client, Command, Id};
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

/// 在当前 LocalSet 中运行 stdio provider。
///
/// `workspace` 是可信宿主给出的唯一根；客户端 cwd 只能选其后代。
/// 返回前取消并排空本连接拥有的执行，调用方随后关闭 Application。
/// stdout 独占协议；不协商持久会话恢复和客户端文件/终端回调。
pub async fn serve_stdio(
    client: Client,
    workspace: PathBuf,
    role: String,
    model: String,
) -> acp::Result<()> {
    use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
    let transport = acp::ByteStreams::new(
        tokio::io::stdout().compat_write(),
        crate::transport::LimitedRead::new(tokio::io::stdin().compat()),
    );
    serve(client, workspace, role, model, transport).await
}

/// 传输可注入供独立协议对端合同测试使用。
pub async fn serve<T: acp::ConnectTo<acp::Agent>>(
    client: Client,
    workspace: PathBuf,
    role: String,
    model: String,
    transport: T,
) -> acp::Result<()> {
    let root = std::fs::canonicalize(workspace).map_err(|_| acp::Error::invalid_params())?;
    let (bridge, pump) = Bridge::new(client.clone());
    let state = Arc::new(State {
        bridge,
        sessions: Mutex::new(HashMap::new()),
        initialized: Mutex::new(false),
        root,
        role,
        model,
    });
    let connection = run_connection(state.clone(), transport);
    let local = async {
        let cancellation = client.application().cancellation();
        let result = tokio::select! {
            result = connection => result,
            _ = cancellation.cancelled() => Ok(()),
        };
        drain(&client, &state).await;
        drop(state);
        result
    };
    let (result, ()) = tokio::join!(local, pump);
    result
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
                responder.respond_with_result(create_session(&new_session, request).await)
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
                    responder
                        .respond_with_result(crate::prompt::prompt(&prompt, request, peer).await)
                })
            },
            acp::on_receive_request!(),
        )
        .on_receive_notification(
            async move |request: CancelNotification, _| cancel_session(&state, request).await,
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
    Ok(
        InitializeResponse::new(acp::schema::ProtocolVersion::V1).agent_capabilities(
            AgentCapabilities::new().prompt_capabilities(PromptCapabilities::new().image(true)),
        ),
    )
}

async fn create_session(
    state: &State,
    request: NewSessionRequest,
) -> acp::Result<NewSessionResponse> {
    if !*state.initialized.lock().await || !request.mcp_servers.is_empty() {
        return Err(acp::Error::invalid_params());
    }
    let workspace = std::fs::canonicalize(request.cwd).map_err(|_| acp::Error::invalid_params())?;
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

async fn cancel_session(state: &State, request: CancelNotification) -> acp::Result<()> {
    let sessions = state.sessions.lock().await;
    let session = sessions
        .get(&request.session_id)
        .ok_or_else(acp::Error::invalid_params)?;
    // Wake the prompt's permission select before requesting Run cancellation.
    session.cancel.cancel();
    let agent = session.agent;
    drop(sessions);
    state
        .bridge
        .command(Command::CancelCurrent { agent })
        .await?;
    Ok(())
}

async fn drain(client: &Client, state: &State) {
    let sessions = state.sessions.lock().await;
    let agents = sessions
        .values()
        .map(|session| {
            session.cancel.cancel();
            session.agent
        })
        .collect::<Vec<_>>();
    drop(sessions);
    for agent in &agents {
        let _ = client
            .command(Command::CancelCurrent { agent: *agent })
            .await;
    }
    let mut events = client.subscribe();
    loop {
        let Ok(snapshot) = client.snapshot().await else {
            break;
        };
        if agents.iter().all(|id| {
            snapshot
                .agents
                .get(id)
                .is_none_or(|agent| agent.current.is_none())
        }) {
            break;
        }
        if events.recv().await.is_err() {
            break;
        }
    }
}

pub(crate) type Peer = ConnectionTo<acp::Client>;

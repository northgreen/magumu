//! 官方 MCP 模块组合根：唯一宿主能力、独立 reactor、持续受管双 pump。
use composition_compat::{
    Component, Data, component_interface,
    portable::{CallContext, CallEffect},
};
use magumu_mcp_protocol::service::{Request, Response};
use magumu_orchestration::module_capabilities::{
    attachments::AttachmentsClient,
    audit::{AuditClient, AuditSession, AuditSessionClient},
    capabilities::CandidatesClient,
    tools::ToolRegistryClient,
};
use magumu_orchestration::{Error, Result};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

struct Message {
    request: Request,
    result: oneshot::Sender<Result<Response>>,
}
struct State {
    bridge: Rc<crate::bridge::Bridge>,
    settings: RefCell<crate::Settings>,
    sender: mpsc::Sender<Message>,
    receiver: RefCell<Option<mpsc::Receiver<Message>>>,
    cancel: CancellationToken,
    audit_cancel: CancellationToken,
    ready: Notify,
    audit_ready: std::cell::Cell<bool>,
    audit_session: composition_compat::portable::ServiceRef<AuditSession>,
}
/// 可移植组件，输入只含可信配置和宿主选择的私有 token 目录。
#[derive(Component)]
#[component(portable, initialize = initialize, input_name = "app.mcp.inputs")]
pub struct Mcp {
    /// 可信配置 Reader 校验后的服务器声明，仅在模块边界解析。
    #[input]
    settings: Data,
    /// 原宿主指定的私有凭据根，远端声明无法替换。
    #[input]
    oauth_root: String,
    #[inject]
    tools: ToolRegistryClient,
    #[inject]
    candidates: CandidatesClient,
    #[inject]
    attachments: AttachmentsClient,
    #[inject]
    audit: AuditClient,
    #[state]
    state: RefCell<Option<Rc<State>>>,
}
async fn initialize(
    instance: Mcp,
    context: CallContext,
) -> composition_compat::Result<CallEffect<Mcp>> {
    let tools = instance.tools.in_context(context.clone()).open().await?;
    let candidates = instance
        .candidates
        .in_context(context.clone())
        .open()
        .await?;
    let audit_session =
        instance.audit.in_context(context.clone()).open().await?;
    let host = crate::remote::Host::new(
        context,
        tools,
        candidates,
        instance.attachments.clone(),
    );
    let bridge = Rc::new(crate::bridge::Bridge::remote(host));
    bridge.set_oauth_root(instance.oauth_root.clone().into());
    let settings =
        serde_json::from_value(instance.settings.clone().into_json()?)
            .map_err(|error| {
                composition_compat::Error::Script(error.to_string())
            })?;
    let (sender, receiver) = mpsc::channel(32);
    let state = Rc::new(State {
        bridge,
        settings: RefCell::new(settings),
        sender,
        receiver: RefCell::new(Some(receiver)),
        cancel: CancellationToken::new(),
        audit_cancel: CancellationToken::new(),
        ready: Notify::new(),
        audit_ready: std::cell::Cell::new(false),
        audit_session,
    });
    *instance.state.borrow_mut() = Some(state.clone());
    Ok(CallEffect {
        value: Ok(instance),
        undo: Some(Box::new(move |context| {
            Box::pin(async move {
                state.cancel.cancel();
                state.bridge.remote.as_ref().unwrap().bind(context);
                let result = state.bridge.close_all().await;
                state.audit_cancel.cancel();
                result.map_err(|error| {
                    composition_compat::Error::Script(error.to_string())
                })
            })
        })),
    })
}
#[component_interface(namespace = "app", name = "mcp", version = 2, portable)]
impl Mcp {
    /// 管理和审计 pump 各有独立、持续在途的宿主调用上下文。
    pub async fn request(
        &self,
        context: CallContext,
        request: Request,
    ) -> composition_compat::Result<Result<Response>> {
        let state = self
            .state
            .borrow()
            .as_ref()
            .cloned()
            .ok_or(composition_compat::Error::Closed)?;
        match request {
            Request::AuditPump => {
                if state.audit_ready.replace(true) {
                    return Ok(Err(Error::InvalidTransition(
                        "MCP审计pump已启动".into(),
                    )));
                }
                let (port, worker) = crate::audit::Port::install_remote(
                    AuditSessionClient::new(
                        state.audit_session.object.clone(),
                        context,
                    )?,
                );
                state.bridge.remote_audit(port);
                state.ready.notify_waiters();
                state.audit_cancel.cancelled().await;
                Ok(worker
                    .close()
                    .await
                    .map(|()| Response::Done)
                    .map_err(crate::bridge::protocol))
            }
            Request::Pump => Ok(pump(state, context).await),
            Request::Stop => {
                state.cancel.cancel();
                Ok(Ok(Response::Done))
            }
            request => {
                let (result, answer) = oneshot::channel();
                state
                    .sender
                    .send(Message { request, result })
                    .await
                    .map_err(|_| composition_compat::Error::Closed)?;
                Ok(answer
                    .await
                    .map_err(|_| composition_compat::Error::Closed)?)
            }
        }
    }
}
async fn pump(state: Rc<State>, context: CallContext) -> Result<Response> {
    let mut receiver =
        state.receiver.borrow_mut().take().ok_or_else(|| {
            Error::InvalidTransition("MCP管理pump已启动".into())
        })?;
    state.bridge.remote.as_ref().unwrap().bind(context);
    while !state.audit_ready.get() {
        tokio::select! {
            _ = state.cancel.cancelled() => return Err(Error::Cancelled),
            _ = state.ready.notified() => {},
        }
    }
    loop {
        tokio::select! {
            biased;
            _ = state.cancel.cancelled() => break,
            message = receiver.recv() => {
                let Some(message) = message else { break; };
                let result = dispatch(&state, message.request).await;
                let _ = message.result.send(result);
            },
            _ = state.bridge.notify.notified() => {
                let servers = state.bridge.servers.borrow().keys().cloned().collect::<Vec<_>>();
                for server in servers {
                    if let Err(error) = state.bridge.refresh(&server, &state.cancel).await {
                        tracing::warn!(event = "mcp_catalog_refresh_failed", error = %error);
                    }
                }
            },
        }
    }
    receiver.close();
    while let Some(message) = receiver.recv().await {
        let _ = message.result.send(Err(Error::Cancelled));
    }
    let result = state.bridge.close_all().await;
    state.audit_cancel.cancel();
    result.map(|()| Response::Done)
}
async fn dispatch(state: &State, request: Request) -> Result<Response> {
    let bridge = &state.bridge;
    let cancel = &state.cancel;
    match request {
        Request::Servers => Ok(Response::Servers(
            state.settings.borrow().servers.keys().cloned().collect(),
        )),
        Request::Start => {
            let settings = state.settings.borrow().clone();
            for (name, server) in settings.servers {
                if !server.enabled
                    || server.oauth.is_some()
                    || !server.connection.missing_environment().is_empty()
                {
                    continue;
                }
                bridge
                    .prepare(name.clone(), &server.connection, cancel)
                    .await?;
                bridge
                    .remote
                    .as_ref()
                    .unwrap()
                    .approve(&name, bridge)
                    .await?;
            }
            Ok(Response::Done)
        }
        Request::Open(name) => {
            let settings = server(state, &name)?;
            let specs = if settings.oauth.is_some() {
                let crate::Connection::StreamableHttp(http) =
                    settings.connection
                else {
                    return Err(Error::Configuration(
                        "OAuth仅适用于HTTP服务器".into(),
                    ));
                };
                bridge.prepare_authorized(name, &http, cancel).await?
            } else {
                bridge.prepare(name, &settings.connection, cancel).await?
            };
            Ok(Response::Tools(specs))
        }
        Request::Approve(name) => bridge
            .remote
            .as_ref()
            .unwrap()
            .approve(&name, bridge)
            .await
            .map(Response::Tools),
        Request::Group(name) => {
            bridge.publish_group(&name).await.map(Response::Revision)
        }
        Request::Refresh(name) => {
            bridge.refresh(&name, cancel).await.map(Response::Tools)
        }
        Request::Close(name) => {
            bridge.close(&name).await.map(|()| Response::Done)
        }
        Request::Login(name) => {
            let settings = server(state, &name)?;
            let (crate::Connection::StreamableHttp(http), Some(oauth)) =
                (settings.connection, settings.oauth)
            else {
                return Err(Error::Configuration(
                    "服务器须显式配置HTTP及OAuth".into(),
                ));
            };
            bridge
                .login(name, &http, &oauth, cancel)
                .await
                .map(Response::Url)
        }
        Request::Authorize(name) => bridge
            .authorize(&name, cancel)
            .await
            .map(|()| Response::Done),
        Request::Logout(name) => {
            bridge.logout(&name).await.map(|()| Response::Done)
        }
        Request::Load(name, input) => {
            if state.settings.borrow().servers.contains_key(&name) {
                return Err(Error::Configuration("MCP服务器声明已存在".into()));
            }
            let settings: crate::ServerSettings = input.into();
            let specs = bridge
                .prepare(name.clone(), &settings.connection, cancel)
                .await?;
            state.settings.borrow_mut().servers.insert(name, settings);
            Ok(Response::Tools(specs))
        }
        Request::Declaration(name) => {
            Ok(Response::Declaration(server(state, &name)?.try_into()?))
        }
        Request::Resources(name, cursor) => bridge
            .resources(&name, cursor, cancel)
            .await
            .map(Response::Page),
        Request::Resource(name, uri) => bridge
            .resource(&name, uri, cancel)
            .await
            .map(Response::Resource),
        Request::Prompts(name, cursor) => bridge
            .prompts(&name, cursor, cancel)
            .await
            .map(Response::Page),
        Request::Prompt(server, name, args) => bridge
            .prompt(&server, name, args, cancel)
            .await
            .map(Response::Prompt),
        Request::Pump | Request::AuditPump | Request::Stop => {
            Err(Error::InvalidTransition("MCP管理请求分派错误".into()))
        }
    }
}
fn server(state: &State, name: &str) -> Result<crate::ServerSettings> {
    state
        .settings
        .borrow()
        .servers
        .get(name)
        .cloned()
        .ok_or_else(|| Error::Unknown("MCP服务器".into()))
}

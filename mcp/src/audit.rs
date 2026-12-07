//! Send传输到宿主LocalSet的有界审计端口；确认begin后才准许网络发送。
use magumu_run_controller::module_capabilities::audit::AuditSessionClient;
use magumu_run_controller::{
    Application,
    network_audit::{self as audit, NetworkAuditClient},
};
use magumu_session_api::network_audit::{
    Correlation, Direction, Outcome, Progress, Purpose, Start,
};
use std::rc::Rc;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

fn host_direction(value: Direction) -> audit::Direction {
    match value {
        Direction::Request => audit::Direction::Request,
        Direction::Response => audit::Direction::Response,
    }
}
fn host_outcome(value: Outcome) -> audit::Outcome {
    match value {
        Outcome::Completed => audit::Outcome::Completed,
        Outcome::HttpRejected => audit::Outcome::HttpRejected,
        Outcome::Transport => audit::Outcome::Transport,
        Outcome::Timeout => audit::Outcome::Timeout,
        Outcome::Cancelled => audit::Outcome::Cancelled,
        Outcome::Protocol => audit::Outcome::Protocol,
        Outcome::Interrupted => audit::Outcome::Interrupted,
    }
}
fn host_progress(value: Progress) -> audit::Progress {
    audit::Progress {
        send_invoked: value.send_invoked,
        sent_bytes: value.sent_bytes,
        status: value.status,
        received_bytes: value.received_bytes,
        chunks: value.chunks,
        phase: value.phase,
    }
}
fn host_start(value: Start) -> audit::Start {
    let purpose = match value.purpose {
        Purpose::Chat => audit::Purpose::Chat,
        Purpose::Responses => audit::Purpose::Responses,
        Purpose::Discovery => audit::Purpose::Discovery,
        Purpose::Embedding => audit::Purpose::Embedding,
        Purpose::Rerank => audit::Purpose::Rerank,
        Purpose::Mcp => audit::Purpose::Mcp,
        Purpose::OAuth => audit::Purpose::OAuth,
    };
    audit::Start {
        purpose,
        route: value.route,
        correlation: value.correlation,
        sent_bytes: value.sent_bytes,
    }
}

#[derive(Clone)]
enum Owner {
    Host(Application),
    Module(AuditSessionClient, Rc<tokio::sync::Mutex<()>>),
}
struct Client {
    owner: Owner,
    native: Option<NetworkAuditClient>,
}
impl Client {
    async fn capture(&self, id: u64, direction: Direction, bytes: Vec<u8>) {
        match &self.owner {
            Owner::Host(_) => {
                let _ = self
                    .native
                    .as_ref()
                    .unwrap()
                    .capture(id, host_direction(direction), bytes)
                    .await;
            }
            Owner::Module(client, lock) => {
                let _guard = lock.lock().await;
                let _ =
                    client.capture(id, host_direction(direction), bytes).await;
            }
        }
    }
    async fn register_secret(
        &self,
        secret: String,
    ) -> composition_compat::Result<Result<(), audit::Failure>> {
        match &self.owner {
            Owner::Host(_) => {
                self.native.as_ref().unwrap().register_secret(secret).await
            }
            Owner::Module(client, lock) => {
                let _guard = lock.lock().await;
                client.register_secret(secret).await
            }
        }
    }
    async fn finish(
        &self,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> composition_compat::Result<Result<(), audit::Failure>> {
        match &self.owner {
            Owner::Host(_) => {
                self.native
                    .as_ref()
                    .unwrap()
                    .finish(id, host_outcome(outcome), host_progress(progress))
                    .await
            }
            Owner::Module(client, lock) => {
                let _guard = lock.lock().await;
                client
                    .finish(id, host_outcome(outcome), host_progress(progress))
                    .await
            }
        }
    }
}

/// SDK线程可克隆的有限通道；内部没有Rc或unsafe Send。
#[derive(Clone)]
pub struct Port {
    sender: mpsc::Sender<Begin>,
    correlation: std::sync::Arc<CorrelationState>,
}
#[derive(Default)]
struct CorrelationState {
    gate: std::sync::Arc<tokio::sync::Mutex<()>>,
    current: std::sync::Mutex<Option<(String, Correlation)>>,
}
/// 单个会话的工具调用关联租约；只标记对应 tools/call，后台 GET 保持无 caller。
pub struct CorrelationLease {
    state: std::sync::Arc<CorrelationState>,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}
impl Drop for CorrelationLease {
    fn drop(&mut self) {
        self.state.current.lock().unwrap().take();
    }
}
struct Begin {
    purpose: Purpose,
    route: String,
    bytes: u64,
    correlation: Correlation,
    answer: oneshot::Sender<Result<Receipt, crate::Error>>,
}
/// 一个真实HTTP请求的审计回执，终态必须显式确认。
pub struct Receipt {
    sender: mpsc::Sender<Event>,
}
enum Event {
    Headers(u16),
    Chunk(usize),
    Json(Direction, Vec<u8>),
    Secret(String, oneshot::Sender<Result<(), crate::Error>>),
    Finish(Outcome, oneshot::Sender<Result<(), crate::Error>>),
}
/// 宿主组件清理持有的任务回执，停止后排空已接受审计请求。
pub struct Worker {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}
impl Worker {
    /// 所有HTTP会话关闭后调用；取消唤醒尚未提交终态的回执。
    pub async fn close(self) -> Result<(), crate::Error> {
        self.cancel.cancel();
        self.task.await.map_err(|_| crate::Error::Protocol)
    }
}
impl Port {
    /// 必须在原Application的LocalSet内安装，审计状态仍由原组件持有。
    pub fn install(app: Application) -> (Self, Worker) {
        Self::install_owner(Owner::Host(app))
    }
    /// 外置组件的专属在途审计 pump；客户端只使用 pump 本次上下文。
    pub fn install_remote(client: AuditSessionClient) -> (Self, Worker) {
        Self::install_owner(Owner::Module(
            client,
            Rc::new(tokio::sync::Mutex::new(())),
        ))
    }
    fn install_owner(owner: Owner) -> (Self, Worker) {
        let (sender, mut receiver) = mpsc::channel::<Begin>(32);
        let cancel = CancellationToken::new();
        let shutdown = cancel.clone();
        let task = tokio::task::spawn_local(async move {
            let mut requests = tokio::task::JoinSet::new();
            let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(32));
            loop {
                // 连续输入也回收已完成任务，避免JoinSet的终态积压。
                while requests.try_join_next().is_some() {}
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    request = receiver.recv() => {
                        let Some(request) = request else { break; };
                        let Ok(permit) = slots.clone().try_acquire_owned() else {
                            let _ = request.answer.send(Err(crate::Error::Protocol));
                            continue;
                        };
                        let app = owner.clone();
                        let cancel = shutdown.clone();
                        requests.spawn_local(async move {
                            let _permit = permit;
                            run(app, request, cancel).await;
                        });
                    }
                    _ = requests.join_next(), if !requests.is_empty() => {}
                }
            }
            receiver.close();
            while let Some(request) = receiver.recv().await {
                let _ = request.answer.send(Err(crate::Error::Cancelled));
            }
            while requests.join_next().await.is_some() {}
        });
        (
            Self {
                sender,
                correlation: Default::default(),
            },
            Worker { cancel, task },
        )
    }
    /// 各服务器隔离关联槽，连接之间绝无同名工具身份串用。
    pub fn session(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            correlation: Default::default(),
        }
    }
    /// 冻结真实宿主 Invocation；同会话工具串行，管理和 SSE 请求继续运行。
    pub async fn correlate(
        &self,
        remote: String,
        correlation: Correlation,
    ) -> CorrelationLease {
        let guard = self.correlation.gate.clone().lock_owned().await;
        *self.correlation.current.lock().unwrap() = Some((remote, correlation));
        CorrelationLease {
            state: self.correlation.clone(),
            _guard: guard,
        }
    }
    /// 仅从真实 outgoing tools/call 匹配宿主冻结关联，其他协议 IO 保持无关联。
    pub async fn message(
        &self,
        route: String,
        body: &[u8],
    ) -> Result<Receipt, crate::Error> {
        let message = serde_json::from_slice::<serde_json::Value>(body).ok();
        let correlation = {
            let current = self.correlation.current.lock().unwrap();
            match (current.as_ref(), message.as_ref()) {
                (Some((remote, correlation)), Some(message))
                    if message["method"] == "tools/call"
                        && message["params"]["name"].as_str()
                            == Some(remote.as_str()) =>
                {
                    correlation.clone()
                }
                _ => Correlation::default(),
            }
        };
        self.begin_correlated(
            Purpose::Mcp,
            route,
            body.len() as u64,
            correlation,
        )
        .await
    }
    /// 严格等待可靠审计begin确认；失败时调用方必须停止发送。
    pub async fn begin(
        &self,
        purpose: Purpose,
        route: String,
        bytes: u64,
    ) -> Result<Receipt, crate::Error> {
        self.begin_correlated(purpose, route, bytes, Correlation::default())
            .await
    }
    async fn begin_correlated(
        &self,
        purpose: Purpose,
        route: String,
        bytes: u64,
        correlation: Correlation,
    ) -> Result<Receipt, crate::Error> {
        let (answer, result) = oneshot::channel();
        self.sender
            .send(Begin {
                purpose,
                route,
                bytes,
                correlation,
                answer,
            })
            .await
            .map_err(|_| crate::Error::Protocol)?;
        result.await.map_err(|_| crate::Error::Protocol)?
    }
}
impl Receipt {
    /// HTTP头到达，只传状态码，禁止传头值。
    pub async fn headers(&self, status: u16) -> Result<(), crate::Error> {
        self.send(Event::Headers(status)).await
    }
    /// 原始响应流实际消耗的字节数。
    pub async fn chunk(&self, bytes: usize) -> Result<(), crate::Error> {
        self.send(Event::Chunk(bytes)).await
    }
    /// 完整协议JSON送原审计组件脱敏，不在MCP中创建第二套存储。
    pub async fn json(
        &self,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> Result<(), crate::Error> {
        self.send(Event::Json(direction, bytes)).await
    }
    /// token在后续正文采集之前登记；原值只传原凭据登记表。
    pub async fn secret(&self, secret: String) -> Result<(), crate::Error> {
        let (answer, result) = oneshot::channel();
        self.send(Event::Secret(secret, answer)).await?;
        result.await.map_err(|_| crate::Error::Protocol)?
    }
    /// 等待终态真正保存，禁止因审计失败重发业务请求。
    pub async fn finish(self, outcome: Outcome) -> Result<(), crate::Error> {
        let (answer, result) = oneshot::channel();
        self.send(Event::Finish(outcome, answer)).await?;
        result.await.map_err(|_| crate::Error::Protocol)?
    }
    async fn send(&self, event: Event) -> Result<(), crate::Error> {
        self.sender
            .send(event)
            .await
            .map_err(|_| crate::Error::Protocol)
    }
}
async fn run(app: Owner, begin: Begin, cancel: CancellationToken) {
    let result = initialize(&app, &begin).await;
    let Ok((scope, client, id)) = result else {
        let _ = begin.answer.send(Err(crate::Error::Protocol));
        return;
    };
    let (sender, mut events) = mpsc::channel(8);
    if begin.answer.send(Ok(Receipt { sender })).is_err() {
        if let Some(scope) = scope {
            let _ = scope.close().await;
        }
        return;
    }
    let mut progress = Progress {
        sent_bytes: (begin.purpose != Purpose::Mcp).then_some(begin.bytes),
        send_invoked: true,
        phase: "response_headers".into(),
        ..Default::default()
    };
    loop {
        let event = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            event = events.recv() => event,
        };
        match event {
            Some(Event::Headers(status)) => {
                progress.status = Some(status);
                progress.received_bytes = Some(0);
                progress.chunks = Some(0);
                progress.phase = "response_body".into();
            }
            Some(Event::Chunk(bytes)) => {
                progress.received_bytes = Some(
                    progress
                        .received_bytes
                        .unwrap_or(0)
                        .saturating_add(bytes as u64),
                );
                progress.chunks =
                    Some(progress.chunks.unwrap_or(0).saturating_add(1));
            }
            Some(Event::Json(direction, bytes)) => {
                let _ = client.capture(id, direction, bytes).await;
            }
            Some(Event::Secret(secret, answer)) => {
                let result = client.register_secret(secret).await;
                let result = match result {
                    Ok(Ok(())) => Ok(()),
                    _ => Err(crate::Error::Protocol),
                };
                let _ = answer.send(result);
            }
            Some(Event::Finish(outcome, answer)) => {
                let result = client.finish(id, outcome, progress).await;
                let result = match result {
                    Ok(Ok(())) => Ok(()),
                    _ => Err(crate::Error::Protocol),
                };
                let cleanup = match scope {
                    Some(scope) => scope.close().await,
                    None => Ok(()),
                };
                let _ = answer.send(
                    result.and(cleanup.map_err(|_| crate::Error::Protocol)),
                );
                return;
            }
            None => {
                let _ = client.finish(id, Outcome::Cancelled, progress).await;
                if let Some(scope) = scope {
                    let _ = scope.close().await;
                }
                return;
            }
        }
    }
}
async fn initialize(
    owner: &Owner,
    begin: &Begin,
) -> Result<(Option<composition_host::Scope>, Client, u64), crate::Error> {
    if let Owner::Module(client, lock) = owner {
        let _guard = lock.lock().await;
        let id = client
            .begin(host_start(Start {
                purpose: begin.purpose,
                route: begin.route.clone(),
                correlation: begin.correlation.clone(),
                sent_bytes: (begin.purpose != Purpose::Mcp)
                    .then_some(begin.bytes),
            }))
            .await
            .map_err(|_| crate::Error::Protocol)?
            .map_err(|_| crate::Error::Protocol)?;
        return Ok((
            None,
            Client {
                owner: owner.clone(),
                native: None,
            },
            id,
        ));
    }
    let Owner::Host(app) = owner else {
        unreachable!()
    };
    let scope = app
        .scope("mcp.http.audit", vec![audit::INTERFACE.into()])
        .await
        .map_err(|_| crate::Error::Protocol)?;
    let result = async {
        let object = scope
            .require(audit::INTERFACE)
            .await
            .map_err(|_| crate::Error::Protocol)?;
        let client = NetworkAuditClient::new(object, scope.context())
            .map_err(|_| crate::Error::Protocol)?;
        let id = client
            .begin(host_start(Start {
                purpose: begin.purpose,
                route: begin.route.clone(),
                correlation: begin.correlation.clone(),
                sent_bytes: (begin.purpose != Purpose::Mcp)
                    .then_some(begin.bytes),
            }))
            .await
            .map_err(|_| crate::Error::Protocol)?
            .map_err(|_| crate::Error::Protocol)?;
        Ok((client, id))
    }
    .await;
    match result {
        Ok((client, id)) => Ok((
            Some(scope),
            Client {
                owner: owner.clone(),
                native: Some(client),
            },
            id,
        )),
        Err(error) => {
            let _ = scope.close().await;
            Err(error)
        }
    }
}

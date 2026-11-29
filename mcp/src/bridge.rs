//! 宿主工具适配：目录回执、会话和附件共享原Application权威。
use crate::{Connection, Session, StdioSettings};
use base64::Engine;
use magumu_agent::{
    AttachmentStore, ContentBlock, Error, LocalFuture, Permission, Registration, Result, Tool,
    ToolContext, ToolOutput, ToolSpec, Tools,
};
use rmcp::model::{CallToolRequestParams, CallToolResult, PaginatedRequestParams};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

/// 一个精确服务器连接，旧工具始终持有旧槽，禁止同名漂移。
type Slot = Rc<RwLock<Option<Session>>>;

pub(crate) struct Connected {
    pub(crate) session: Slot,
    registrations: BTreeMap<String, Registration>,
    pub(crate) candidates: BTreeMap<String, ToolSpec>,
    pub(crate) revision: Rc<Cell<u64>>,
    pub(crate) audit: Option<crate::audit::Port>,
}

/// 由受管MCP组件持有；工具代次完全复用Tools的注册回执。
struct PendingOAuth {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<std::result::Result<Arc<crate::oauth::Authorized>, crate::Error>>,
}
/// 组合根注入的MCP管理边缘；复用原工具目录、附件和应用作用域权威。
pub struct Bridge {
    tools: Option<Tools>,
    store: Option<AttachmentStore>,
    pub(crate) remote: Option<crate::remote::Host>,
    pub(crate) servers: RefCell<BTreeMap<String, Connected>>,
    pub(crate) notify: Arc<tokio::sync::Notify>,
    oauth_root: RefCell<Option<PathBuf>>,
    pending_oauth: RefCell<BTreeMap<String, PendingOAuth>>,
    authorization: RefCell<BTreeMap<String, Arc<crate::oauth::Authorized>>>,
    audit: RefCell<Option<crate::audit::Port>>,
    audit_worker: RefCell<Option<crate::audit::Worker>>,
    application: RefCell<Option<magumu_agent::Application>>,
    groups: RefCell<BTreeMap<String, composition_host::Scope>>,
}
impl Bridge {
    /// 模块侧只保存拥有型服务引用，所有宿主资源仍归原 Application。
    pub fn remote(host: crate::remote::Host) -> Self {
        Self {
            tools: None,
            store: None,
            remote: Some(host),
            servers: RefCell::new(BTreeMap::new()),
            notify: Arc::new(tokio::sync::Notify::new()),
            oauth_root: RefCell::new(None),
            pending_oauth: RefCell::new(BTreeMap::new()),
            authorization: RefCell::new(BTreeMap::new()),
            audit: RefCell::new(None),
            audit_worker: RefCell::new(None),
            application: RefCell::new(None),
            groups: RefCell::new(BTreeMap::new()),
        }
    }

    /// 注入专属审计 pump；其受管请求必须覆盖全部传输生存期。
    pub fn remote_audit(&self, port: crate::audit::Port) {
        *self.audit.borrow_mut() = Some(port);
    }
    /// 准备独立传输候选；复用相同发现、批准和受管工具执行链。
    pub async fn prepare(
        &self,
        server: String,
        connection: &Connection,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolSpec>> {
        match connection {
            Connection::Stdio(settings) => self.connect(server, settings, cancel).await,
            Connection::StreamableHttp(settings) => {
                self.check_identity(&server)?;
                let port = self
                    .audit
                    .borrow()
                    .as_ref()
                    .map(crate::audit::Port::session);
                let session = if let Some(port) = port.clone() {
                    let inner = crate::http::client(settings).await.map_err(protocol)?;
                    Session::connect_http_with_client(
                        settings,
                        crate::audit_client::Audited { inner, port },
                        cancel,
                        self.notify.clone(),
                    )
                    .await
                    .map_err(protocol)?
                } else {
                    Session::connect_http_notifying(settings, cancel, self.notify.clone())
                        .await
                        .map_err(protocol)?
                };
                self.accept_audited(server, session, cancel, port).await
            }
        }
    }

    fn check_identity(&self, server: &str) -> Result<()> {
        if server.is_empty() || server.len() > 128 || self.servers.borrow().contains_key(server) {
            return Err(Error::Configuration("MCP服务器身份重复或无效".into()));
        }
        Ok(())
    }
    /// 发布批准后的受管工具服务；不执行远端工具。
    pub async fn ready(&self) -> Result<()> {
        match &self.tools {
            Some(tools) => tools.ready().await,
            None => Ok(()),
        }
    }
    /// 只接收组合根的目录和附件，不创建Application或Coordinator。
    pub fn new(tools: Tools, store: AttachmentStore) -> Self {
        Self {
            tools: Some(tools),
            store: Some(store),
            remote: None,
            servers: RefCell::new(BTreeMap::new()),
            notify: Arc::new(tokio::sync::Notify::new()),
            oauth_root: RefCell::new(None),
            pending_oauth: RefCell::new(BTreeMap::new()),
            authorization: RefCell::new(BTreeMap::new()),
            audit: RefCell::new(None),
            audit_worker: RefCell::new(None),
            application: RefCell::new(None),
            groups: RefCell::new(BTreeMap::new()),
        }
    }

    /// 原Application持有审计权威，MCP清理回执负责排空Send broker。
    pub fn install_audit(&self, app: magumu_agent::Application) {
        *self.application.borrow_mut() = Some(app.clone());
        let (port, worker) = crate::audit::Port::install(app);
        *self.audit.borrow_mut() = Some(port);
        *self.audit_worker.borrow_mut() = Some(worker);
    }

    /// 只登记候选能力组，批准权仍归Coordinator与Journal。
    pub async fn publish_group(&self, server: &str) -> Result<u64> {
        use magumu_agent::capability::{Definition, Member, service};
        if let Some(remote) = &self.remote {
            return remote.publish_group(server, self).await;
        }
        let app = self
            .application
            .borrow()
            .clone()
            .ok_or_else(|| Error::Configuration("MCP宿主尚未装配".into()))?;
        let members = self
            .servers
            .borrow()
            .get(server)
            .ok_or_else(|| Error::Unknown("MCP服务器".into()))?
            .candidates
            .values()
            .map(|spec| Member::Tool(spec.name.clone()))
            .collect();
        let existing = self.groups.borrow().get(server).cloned();
        let scope = match existing {
            Some(scope) => scope,
            None => app
                .scope(
                    format!("mcp.group:{server}"),
                    vec![service::INTERFACE.into()],
                )
                .await
                .map_err(|_| Error::Protocol("MCP能力owner创建失败".into()))?,
        };
        let object = scope
            .require(service::INTERFACE)
            .await
            .map_err(|_| Error::Protocol("MCP能力目录缺失".into()))?;
        let client = service::CapabilityServiceClient::new(object, scope.context())
            .map_err(|_| Error::Protocol("MCP能力目录绑定失败".into()))?;
        let revision = client
            .register(Definition {
                name: group_name(server),
                description: format!("MCP服务器：{server}"),
                members,
            })
            .await
            .map_err(|_| Error::Protocol("MCP能力候选登记失败".into()))??;
        self.groups.borrow_mut().insert(server.into(), scope);
        Ok(revision)
    }

    /// 组合根指定专用私有token目录，不能由远端声明提供路径。
    pub fn set_oauth_root(&self, root: PathBuf) {
        *self.oauth_root.borrow_mut() = Some(root);
    }

    /// 显式开始授权并返回给可信用户的URL，不自动启动浏览器。
    pub async fn login(
        &self,
        server: String,
        settings: &crate::HttpSettings,
        oauth: &crate::oauth::Settings,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let root = self
            .oauth_root
            .borrow()
            .clone()
            .ok_or_else(|| Error::Configuration("MCP OAuth私有存储根尚未装配".into()))?;
        let domain = format!("{server}\n{}", settings.endpoint);
        let audit = self.audit.borrow().clone();
        let pending = crate::oauth::Pending::begin(
            settings,
            oauth,
            root,
            &domain,
            cancel,
            Arc::new(crate::oauth::network::Network {
                allow_private: settings.allow_private,
                audit,
            }),
        )
        .await
        .map_err(protocol)?;
        let url = pending.authorization_url().to_owned();
        let shutdown = cancel.child_token();
        let token = shutdown.clone();
        let task = tokio::task::spawn_local(async move { pending.finish(&token).await });
        let previous = self.pending_oauth.borrow_mut().insert(
            server,
            PendingOAuth {
                cancel: shutdown,
                task,
            },
        );
        if let Some(previous) = previous {
            previous.cancel.cancel();
            let _ = previous.task.await;
        }
        Ok(url)
    }

    /// 等待用户本地回调，成功后只保存授权能力，不自动扩大工具白名单。
    pub async fn authorize(&self, server: &str, cancel: &CancellationToken) -> Result<()> {
        if self
            .pending_oauth
            .borrow()
            .get(server)
            .is_some_and(|pending| !pending.task.is_finished())
        {
            return Err(Error::InvalidTransition("OAuth回调尚未完成".into()));
        }
        let pending = self
            .pending_oauth
            .borrow_mut()
            .remove(server)
            .ok_or_else(|| Error::Unknown("MCP待决授权".into()))?;
        if cancel.is_cancelled() {
            pending.cancel.cancel();
        }
        let authorized = pending
            .task
            .await
            .map_err(|_| Error::Interrupted)?
            .map_err(protocol)?;
        self.authorization
            .borrow_mut()
            .insert(server.into(), authorized);
        Ok(())
    }

    /// 先关闭服务器并撤回工具，再销毁待决state、listener及持久token。
    pub async fn logout(&self, server: &str) -> Result<()> {
        let pending = self.pending_oauth.borrow_mut().remove(server);
        if let Some(pending) = pending {
            pending.cancel.cancel();
            let _ = pending.task.await;
        }
        if self.servers.borrow().contains_key(server) {
            self.close(server).await?;
        }
        let authorization = self.authorization.borrow_mut().remove(server);
        if let Some(authorization) = authorization {
            authorization.logout().await.map_err(protocol)?;
        }
        Ok(())
    }

    /// OAuth授权完成后的HTTP准备复用同一个候选与注册所有权。
    pub async fn prepare_authorized(
        &self,
        server: String,
        settings: &crate::HttpSettings,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolSpec>> {
        self.check_identity(&server)?;
        if settings.bearer_env.is_some() {
            return Err(Error::Configuration("OAuth与环境Bearer互斥".into()));
        }
        let mut authorization = self.authorization.borrow().get(&server).cloned();
        if authorization.is_none() {
            let audit = self.audit.borrow().clone();
            let root = self
                .oauth_root
                .borrow()
                .clone()
                .ok_or_else(|| Error::Configuration("MCP OAuth存储根缺失".into()))?;
            authorization = crate::oauth::Authorized::restore(
                settings,
                root,
                &format!("{server}\n{}", settings.endpoint),
                Arc::new(crate::oauth::network::Network {
                    allow_private: settings.allow_private,
                    audit,
                }),
                cancel,
            )
            .await
            .map_err(protocol)?;
        }
        let authorization = authorization
            .ok_or_else(|| Error::PermissionDenied("请先显式完成MCP OAuth授权".into()))?;
        self.authorization
            .borrow_mut()
            .insert(server.clone(), authorization.clone());
        let inner = crate::http::client(settings).await.map_err(protocol)?;
        let transport = crate::oauth::transport::Transport {
            inner,
            authorization,
        };
        let port = self
            .audit
            .borrow()
            .as_ref()
            .map(crate::audit::Port::session);
        let session = if let Some(port) = port.clone() {
            let transport = crate::oauth::transport::Transport {
                inner: crate::audit_client::Audited {
                    inner: transport.inner,
                    port,
                },
                authorization: transport.authorization,
            };
            Session::connect_http_with_client(settings, transport, cancel, self.notify.clone())
                .await
                .map_err(protocol)?
        } else {
            Session::connect_http_with_client(settings, transport, cancel, self.notify.clone())
                .await
                .map_err(protocol)?
        };
        self.accept_audited(server, session, cancel, port).await
    }

    /// 调用方必须已批准服务器启动声明；仅发布候选，不扩张角色白名单。
    pub async fn connect(
        &self,
        server: String,
        settings: &StdioSettings,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolSpec>> {
        self.check_identity(&server)?;
        let session = Session::connect_notifying(settings, cancel, self.notify.clone())
            .await
            .map_err(protocol)?;
        self.accept(server, session, cancel).await
    }

    async fn accept(
        &self,
        server: String,
        session: Session,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolSpec>> {
        self.accept_audited(server, session, cancel, None).await
    }
    async fn accept_audited(
        &self,
        server: String,
        session: Session,
        cancel: &CancellationToken,
        audit: Option<crate::audit::Port>,
    ) -> Result<Vec<ToolSpec>> {
        let initial_revision = session.catalog_revision();
        let candidates = match discover(&server, &session, cancel).await {
            Ok(candidates) => candidates,
            Err(error) => {
                session.close().await.map_err(protocol)?;
                return Err(error);
            }
        };
        if session.catalog_revision() != initial_revision {
            session.close().await.map_err(protocol)?;
            return Err(Error::InvalidTransition("MCP初始目录已变化".into()));
        }
        if let Err(error) = self.check_identity(&server) {
            session.close().await.map_err(protocol)?;
            return Err(error);
        }
        let specs = candidates.values().cloned().collect();
        let revision = Rc::new(Cell::new(session.catalog_revision()));
        self.servers.borrow_mut().insert(
            server,
            Connected {
                session: Rc::new(RwLock::new(Some(session))),
                registrations: BTreeMap::new(),
                candidates,
                revision,
                audit,
            },
        );
        Ok(specs)
    }

    /// 显式批准当前候选；remote hints永远不能成为自动授权规则。
    pub fn approve(&self, server: &str) -> Result<Vec<ToolSpec>> {
        let tools = self
            .tools
            .as_ref()
            .ok_or_else(|| Error::InvalidTransition("外置MCP须使用受管异步批准".into()))?;
        let mut servers = self.servers.borrow_mut();
        let connected = servers
            .get_mut(server)
            .ok_or_else(|| Error::Unknown("MCP服务器".into()))?;
        let guard = connected
            .session
            .try_read()
            .map_err(|_| Error::InvalidTransition("MCP服务器正在退役".into()))?;
        let session = guard.as_ref().ok_or(Error::Interrupted)?;
        if session.catalog_revision() != connected.revision.get() {
            return Err(Error::InvalidTransition("MCP候选目录已失效".into()));
        }
        for (remote, spec) in &connected.candidates {
            if connected.registrations.contains_key(remote) {
                continue;
            }
            let registration = tools.register(
                spec.clone(),
                RemoteTool {
                    session: connected.session.clone(),
                    remote: remote.clone(),
                    server: server.into(),
                    store: self.store.clone().ok_or(Error::Interrupted)?,
                    revision: connected.revision.clone(),
                    audit: connected.audit.clone(),
                },
            )?;
            connected.registrations.insert(remote.clone(), registration);
        }
        Ok(tools
            .snapshot()
            .into_iter()
            .filter(|spec| {
                connected
                    .candidates
                    .values()
                    .any(|candidate| candidate.name == spec.name)
            })
            .collect())
    }

    /// 刷新候选；删除和修改立即撤销旧回执，新增项等待approve。
    pub async fn refresh(&self, server: &str, cancel: &CancellationToken) -> Result<Vec<ToolSpec>> {
        let slot = self.slot(server)?;
        let guard = slot.read().await;
        let session = guard.as_ref().ok_or(Error::Interrupted)?;
        let revision = session.catalog_revision();
        let candidates = discover(server, session, cancel).await?;
        if session.catalog_revision() != revision {
            return Err(Error::InvalidTransition("MCP目录在刷新时变化".into()));
        }
        let (specs, changed) = {
            let mut servers = self.servers.borrow_mut();
            let connected = servers.get_mut(server).ok_or(Error::Interrupted)?;
            let changed = connected.candidates != candidates;
            connected
                .registrations
                .retain(|remote, _| candidates.get(remote) == connected.candidates.get(remote));
            let specs = candidates.values().cloned().collect();
            connected.candidates = candidates;
            connected.revision.set(revision);
            (specs, changed)
        };
        let published = self.groups.borrow().contains_key(server)
            || self
                .remote
                .as_ref()
                .is_some_and(|host| host.published(server));
        if let Some(remote) = &self.remote {
            let candidates = self
                .servers
                .borrow()
                .get(server)
                .ok_or(Error::Interrupted)?
                .candidates
                .clone();
            remote.refresh(server, &candidates).await?;
        }
        if changed && published {
            self.publish_group(server).await?;
        }
        Ok(specs)
    }

    /// 受管维护任务只响应服务器失效通知；新增候选继续等待显式批准。
    pub(crate) async fn maintain(&self, cancel: CancellationToken) {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = self.notify.notified() => {}
            }
            let servers: Vec<_> = self.servers.borrow().keys().cloned().collect();
            for server in servers {
                if cancel.is_cancelled() {
                    return;
                }
                // 刷新失败保持旧批准失效，不用旧目录掩盖协议错误。
                if self.refresh(&server, &cancel).await.is_err() {
                    tracing::warn!(
                        event = "mcp_catalog_refresh_failed",
                        "MCP目录刷新失败，旧批准保持失效"
                    );
                }
            }
        }
    }

    /// 先撤回目录，后排空已接受请求并关闭真实进程；失败保持明确错误。
    pub async fn close(&self, server: &str) -> Result<()> {
        if let Some(remote) = &self.remote {
            remote.close(server).await?;
        }
        let group = self.groups.borrow_mut().remove(server);
        if let Some(group) = group {
            group
                .close()
                .await
                .map_err(|_| Error::Protocol("MCP能力owner回收失败".into()))?;
        }
        let connected = self
            .servers
            .borrow_mut()
            .remove(server)
            .ok_or_else(|| Error::Unknown("MCP服务器".into()))?;
        drop(connected.registrations);
        if let Some(session) = connected.session.write().await.take() {
            session.close().await.map_err(protocol)?;
        }
        Ok(())
    }

    /// 应用退役时逐项关闭；没有自动重放或后台重连。
    pub async fn close_all(&self) -> Result<()> {
        let pending = std::mem::take(&mut *self.pending_oauth.borrow_mut());
        for (_, pending) in pending {
            pending.cancel.cancel();
            let _ = pending.task.await;
        }
        let servers: Vec<_> = self.servers.borrow().keys().cloned().collect();
        let mut failure = None;
        for server in servers {
            if let Err(error) = self.close(&server).await {
                failure = Some(error);
            }
        }
        let worker = self.audit_worker.borrow_mut().take();
        if let Some(worker) = worker
            && let Err(error) = worker.close().await
        {
            failure = Some(protocol(error));
        }
        failure.map_or(Ok(()), Err)
    }

    pub(crate) fn slot(&self, server: &str) -> Result<Slot> {
        self.servers
            .borrow()
            .get(server)
            .map(|entry| entry.session.clone())
            .ok_or_else(|| Error::Unknown("MCP服务器".into()))
    }
}

pub(crate) async fn discover(
    server: &str,
    session: &Session,
    cancel: &CancellationToken,
) -> Result<BTreeMap<String, ToolSpec>> {
    let mut cursor = None;
    let mut seen = BTreeSet::new();
    let mut tools = BTreeMap::new();
    for _ in 0..64 {
        let params = cursor.map(|cursor| {
            let mut params = PaginatedRequestParams::default();
            params.cursor = Some(cursor);
            params
        });
        let page = session.tool_page(params, cancel).await.map_err(protocol)?;
        for tool in page.tools {
            if tools.len() >= 1024 || tools.contains_key(tool.name.as_ref()) {
                return Err(Error::Configuration("MCP工具目录重复或超限".into()));
            }
            let mut input = Value::Object((*tool.input_schema).clone());
            if input
                .get("$schema")
                .is_some_and(|dialect| dialect != "https://json-schema.org/draft/2020-12/schema")
            {
                return Err(Error::Configuration("MCP Schema方言未支持".into()));
            }
            input["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
            magumu_agent::schema::check_schema(&input)?;
            let output = match tool.output_schema {
                Some(schema) => json!({
                    "$schema": "https://json-schema.org/draft/2020-12/schema",
                    "type": "object",
                    "properties": {"structuredContent": schema},
                    "required": ["structuredContent"]
                }),
                None => json!({"type": "object"}),
            };
            magumu_agent::schema::check_schema(&output)?;
            let spec = ToolSpec {
                name: tool_name(server, &tool.name),
                description: format!(
                    "MCP [{server}] {}\n{}",
                    tool.name,
                    tool.description.as_deref().unwrap_or("")
                ),
                input,
                output,
                default_policy: None,
                generation: 0,
                permission: Permission::Execute,
                parallel: false,
            };
            tools.insert(tool.name.to_string(), spec);
        }
        let Some(next) = page.next_cursor else {
            return Ok(tools);
        };
        if !seen.insert(next.clone()) {
            return Err(Error::Configuration("MCP分页游标循环".into()));
        }
        cursor = Some(next);
    }
    Err(Error::Configuration("MCP分页超过64页".into()))
}

/// 长度固定且仅含Provider允许字符；完整远端身份保留在描述与映射中。
pub fn tool_name(server: &str, remote: &str) -> String {
    let server = format!("{:x}", Sha256::digest(server.as_bytes()));
    let remote = format!("{:x}", Sha256::digest(remote.as_bytes()));
    format!("mcp.{}.{}", &server[..8], &remote[..16])
}

/// 能力身份只标识服务器目录，绝无自动角色赋权。
pub fn group_name(server: &str) -> String {
    if server.len() <= 100
        && !server.is_empty()
        && server
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return format!("mcp.{server}");
    }
    format!("mcp.{:x}", Sha256::digest(server.as_bytes()))
}

struct RemoteTool {
    session: Slot,
    remote: String,
    server: String,
    store: AttachmentStore,
    revision: Rc<Cell<u64>>,
    audit: Option<crate::audit::Port>,
}
impl Tool for RemoteTool {
    fn execute(&self, context: ToolContext, args: Value) -> LocalFuture<Result<Value>> {
        let pending = self.execute_content(context, args);
        Box::pin(async move { pending.await.map(|output| output.value) })
    }
    fn execute_content(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<ToolOutput>> {
        let slot = self.session.clone();
        let remote = self.remote.clone();
        let server = self.server.clone();
        let store = self.store.clone();
        let revision = self.revision.clone();
        let audit = self.audit.clone();
        Box::pin(async move {
            let guard = slot.read().await;
            let session = guard.as_ref().ok_or(Error::Interrupted)?;
            if session.catalog_revision() != revision.get() {
                return Err(Error::ToolUnavailable("MCP目录已失效".into()));
            }
            let arguments = args
                .as_object()
                .cloned()
                .ok_or_else(|| Error::InvalidArguments("MCP参数须为对象".into()))?;
            let params = CallToolRequestParams::new(remote).with_arguments(arguments);
            let _audit = match audit {
                Some(port) => Some(
                    port.correlate(
                        params.name.to_string(),
                        magumu_agent::network_audit::Correlation {
                            agent: Some(context.agent),
                            task: Some(context.task),
                            run: Some(context.run),
                            ..Default::default()
                        },
                    )
                    .await,
                ),
                None => None,
            };
            let result = session
                .call(params, &context.cancel)
                .await
                .map_err(protocol)?;
            convert(result, &store, &server)
        })
    }
}

pub(crate) fn convert(
    result: CallToolResult,
    store: &AttachmentStore,
    server: &str,
) -> Result<ToolOutput> {
    if result.is_error == Some(true) {
        return Err(Error::InvalidOutput("MCP远端工具报告isError".into()));
    }
    let mut value = serde_json::to_value(result)
        .map_err(|_| Error::InvalidOutput("MCP工具结果编码失败".into()))?;
    let mut content = Vec::new();
    for item in value["content"].as_array_mut().into_iter().flatten() {
        if !matches!(
            item["type"].as_str(),
            Some("text" | "image" | "resource_link" | "resource")
        ) {
            return Err(Error::InvalidOutput("MCP工具载荷类型尚未支持".into()));
        }
        if item["type"] != "image" {
            continue;
        }
        let encoded = item["data"]
            .as_str()
            .ok_or_else(|| Error::InvalidOutput("MCP图片缺少数据".into()))?;
        if encoded.len() > 12 * 1024 * 1024 {
            return Err(Error::InvalidOutput("MCP图片超过配额".into()));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| Error::InvalidOutput("MCP图片编码无效".into()))?;
        let image = store.import(&bytes, format!("MCP:{server}"))?;
        if item["mimeType"] != image.mime {
            return Err(Error::InvalidOutput("MCP图片MIME与内容矛盾".into()));
        }
        // 图片外层结构保留；二进制只入附件，历史中保存同一个ImageRef。
        item.as_object_mut().unwrap().remove("data");
        item["image"] = serde_json::to_value(&image)
            .map_err(|_| Error::InvalidOutput("MCP图片引用编码失败".into()))?;
        content.push(ContentBlock::Image { image });
    }
    Ok(ToolOutput { value, content })
}

pub(crate) fn protocol(error: crate::Error) -> Error {
    match error {
        crate::Error::Cancelled => Error::Cancelled,
        crate::Error::MissingEnvironment(name) => {
            Error::Configuration(format!("MCP凭据环境变量缺失：{name}"))
        }
        _ => Error::Protocol(error.to_string()),
    }
}

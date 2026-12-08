//! MCP协议边缘：拥有stdio进程与会话，保持宿主的权限和生命周期权威。
//!
//! 此库不自动启动配置中的程序。调用方须先完成信任批准，且每次工具调用
//! 均经过宿主工具执行器。服务器说明和返回内容始终作为不可信外部数据。
pub mod audit;
pub mod audit_client;
pub mod bridge;
pub mod component;
pub mod external;
pub use magumu_mcp_protocol::declaration;
pub mod http;
pub mod material;
pub mod oauth;
mod output;
mod stdio;

pub use magumu_mcp_protocol::{
    Connection, HttpSettings, Lifecycle, ServerSettings, Settings,
    StdioSettings,
};
use rmcp::{
    ClientHandler, ClientLifecycleMode, ClientServiceExt, RoleClient,
    model::{
        CallToolRequestParams, CallToolResult, GetPromptRequestParams,
        GetPromptResult, ListPromptsResult, ListResourcesResult,
        ListToolsResult, PaginatedRequestParams, ProtocolVersion,
        ReadResourceRequestParams, ReadResourceResult,
    },
    service::RunningService,
};
use std::{
    future::Future,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// 连接边缘的错误分类；SDK错误文本和服务器消息不会自动进入日志。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// 启动声明无效，包括零超时、空程序或无效环境键。
    InvalidSettings,
    /// 显式声明的凭据环境变量缺失；不包含变量值。
    MissingEnvironment(String),
    /// 子进程无法创建或stdio无法接通。
    Spawn,
    /// 对端未在期限内完成协议握手。
    StartupTimeout,
    /// 请求被宿主取消；副作用执行状态由服务器报告。
    Cancelled,
    /// 协商或响应不符合当前生命周期。
    Protocol,
    /// 连接关闭时底层任务失败。
    Shutdown,
    /// OAuth元数据、授权码或刷新失败；绝无SDK原始错误内容。
    Authentication,
    /// 回环回调的Host、路径、state或issuer不匹配。
    Callback,
    /// 私有凭据存储权限、I/O或刷新互斥失败。
    CredentialStorage,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "MCP: {self:?}")
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Default)]
struct Handler {
    changes: Arc<AtomicU64>,
    notify: Arc<Notify>,
}
impl ClientHandler for Handler {
    async fn on_tool_list_changed(
        &self,
        _: rmcp::service::NotificationContext<RoleClient>,
    ) {
        let _ = self.changes.fetch_update(
            Ordering::SeqCst,
            Ordering::SeqCst,
            |revision| revision.checked_add(1),
        );
        self.notify.notify_one();
    }
}

/// 已建立的MCP连接。需要宿主保存在受管owner中，并显式close排空。
///
/// SDK默认拒绝未声明的sampling等反向请求；此对象没有本地文件或模型权限。
pub struct Session {
    service: RunningService<RoleClient, Handler>,
    changes: Arc<AtomicU64>,
}

impl Session {
    /// 以白名单环境启动批准后的程序，并在指定期限内完成协商。
    ///
    /// 环境只保留PATH与系统定位变量，密钥按显式映射逐个传入。
    /// 取消或握手失败会丢弃并回收SDK子进程传输，不重试启动命令。
    pub async fn connect(
        settings: &StdioSettings,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        Self::connect_notifying(settings, cancel, Arc::new(Notify::new())).await
    }

    /// 目录通知仅唤醒宿主候选刷新；从未自动批准新增工具。
    pub(crate) async fn connect_notifying(
        settings: &StdioSettings,
        cancel: &CancellationToken,
        notify: Arc<Notify>,
    ) -> Result<Self, Error> {
        let command = command(settings)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let transport =
            stdio::Stdio::spawn(command).map_err(|_| Error::Spawn)?;
        let mode = match settings.lifecycle {
            Lifecycle::Initialize => ClientLifecycleMode::Initialize,
            Lifecycle::Discover => ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        };
        let changes = Arc::new(AtomicU64::new(0));
        let handler = Handler {
            changes: changes.clone(),
            notify,
        };
        let pending = handler.serve_with_lifecycle(transport, mode);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(
                Duration::from_millis(settings.startup_ms), pending,
            ) => match result {
                Ok(Ok(service)) => Ok(Self { service, changes }),
                Ok(Err(_)) => Err(Error::Protocol),
                Err(_) => Err(Error::StartupTimeout),
            },
        }
    }

    /// 已收到的目录失效序号；调用边缘同步拒绝尚未复核的旧批准。
    pub fn catalog_revision(&self) -> u64 {
        self.changes.load(Ordering::SeqCst)
    }

    /// 查询一页工具定义，不把服务器instructions写入系统提示词。
    /// 取消会通过SDK发送notifications/cancelled。
    pub async fn tools(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        request(self.service.list_tools(None), cancel).await
    }

    /// 按服务器游标读取下一页；调用方限制页数并检测重复游标。
    pub async fn tool_page(
        &self,
        params: Option<PaginatedRequestParams>,
        cancel: &CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        request(self.service.list_tools(params), cancel).await
    }

    /// 列出外部资源元数据。URI仍是服务器标识，不授予本地文件访问权。
    pub async fn resources(
        &self,
        params: Option<PaginatedRequestParams>,
        cancel: &CancellationToken,
    ) -> Result<ListResourcesResult, Error> {
        request(self.service.list_resources(params), cancel).await
    }

    /// 读取经宿主批准的资源。反向交互请求默认拒绝，不自动调用模型。
    pub async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        cancel: &CancellationToken,
    ) -> Result<ReadResourceResult, Error> {
        request(self.service.peer().read_resource(params), cancel).await
    }

    /// 列出提示词预设；预设内容只作为用户选择的数据。
    pub async fn prompts(
        &self,
        params: Option<PaginatedRequestParams>,
        cancel: &CancellationToken,
    ) -> Result<ListPromptsResult, Error> {
        request(self.service.list_prompts(params), cancel).await
    }

    /// 展开显式选中的外部预设，保持原消息角色供宿主逐项审查。
    pub async fn prompt(
        &self,
        params: GetPromptRequestParams,
        cancel: &CancellationToken,
    ) -> Result<GetPromptResult, Error> {
        request(self.service.peer().get_prompt(params), cancel).await
    }

    /// 调用已经经宿主授权的工具；不执行自动重试或多轮反向模型调用。
    /// SDK为放弃的请求发送取消通知，服务器是否停止由独立终态决定。
    pub async fn call(
        &self,
        params: CallToolRequestParams,
        cancel: &CancellationToken,
    ) -> Result<CallToolResult, Error> {
        request(self.service.peer().call_tool(params), cancel).await
    }

    /// 关闭连接并等待传输/子进程清理；只有成功返回才报告回收完成。
    pub async fn close(mut self) -> Result<(), Error> {
        self.service.close().await.map_err(|_| Error::Shutdown)?;
        Ok(())
    }
}

fn command(settings: &StdioSettings) -> Result<tokio::process::Command, Error> {
    if settings.command.as_os_str().is_empty() || settings.startup_ms == 0 {
        return Err(Error::InvalidSettings);
    }
    let mut command = tokio::process::Command::new(&settings.command);
    command
        .args(&settings.args)
        .current_dir(&settings.directory)
        .env_clear()
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for key in ["PATH", "SYSTEMROOT", "WINDIR", "LANG"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    for (target, source) in &settings.environment {
        if !environment_name(target) || !environment_name(source) {
            return Err(Error::InvalidSettings);
        }
        let value = std::env::var_os(source)
            .ok_or_else(|| Error::MissingEnvironment(source.clone()))?;
        command.env(target, value);
    }
    Ok(command)
}

fn environment_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().enumerate().all(|(index, byte)| {
            byte == b'_'
                || byte.is_ascii_alphabetic()
                || index > 0 && byte.is_ascii_digit()
        })
}

async fn request<T>(
    pending: impl Future<Output = Result<T, rmcp::ServiceError>>,
    cancel: &CancellationToken,
) -> Result<T, Error> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = pending => result.map_err(|_| Error::Protocol),
    }
}
pub mod remote;

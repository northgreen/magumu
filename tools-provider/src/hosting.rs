//! 宿主装配与外围兼容目录之间的受管工具能力。
use crate::capabilities::{Executor, Handler};
use crate::{Result as ToolResult, ToolSpec};
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ComponentValue, PortableValue, Result};
use composition_compat::{component_interface, path::PathValue};

/// 固定代次及执行能力，外围目录保持自己的业务wire身份。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "tools.binding", version = 1)]
pub struct Binding {
    /// 已分配固定注册代次的工具声明快照，供外围冻结调用身份。
    pub spec: ToolSpec,
    /// 与该目录绑定的受管执行能力；调用时仍须匹配声明中的代次。
    pub executor: ServiceRef<Executor>,
}

/// LSP所有者持有此对象，关闭时撤销登记并排空服务器。
/// 创建者把回收责任登记到实际调用Scope；关闭能力等待核销确认，重复关闭幂等。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "tools.lsp_session", version = 1)]
pub struct LspSession {
    /// 此会话发布的工具声明及执行能力。
    pub bindings: Vec<Binding>,
    /// 会话 owner 持有的关闭能力，用于撤销登记并等待服务器回收。
    pub lifetime: ServiceRef<Lifetime>,
}

/// 原生路径经统一PathValue传递。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "tools.lsp_server", version = 1)]
pub struct ServerConfig {
    /// 在工具参数中选择服务器的精确名称。
    pub name: String,
    /// 服务器工作区根，保留平台原生路径编码。
    pub workspace: PathValue,
    /// 发送给 LSP 服务器的语言标识。
    pub language: String,
    /// 直接启动的可执行程序名或路径。
    pub program: String,
    /// 按独立 argv 项传递的启动参数。
    pub args: Vec<String>,
    /// LSP 请求超时上限，单位为毫秒。
    pub timeout_ms: u64,
}
impl From<crate::lsp::Server> for ServerConfig {
    fn from(server: crate::lsp::Server) -> Self {
        Self {
            name: server.name,
            workspace: server.workspace.into(),
            language: server.language,
            program: server.program,
            args: server.args,
            timeout_ms: server.timeout_ms,
        }
    }
}
impl TryFrom<ServerConfig> for crate::lsp::Server {
    type Error = crate::Error;
    fn try_from(server: ServerConfig) -> ToolResult<Self> {
        Ok(Self {
            name: server.name,
            workspace: server.workspace.try_into()?,
            language: server.language,
            program: server.program,
            args: server.args,
            timeout_ms: server.timeout_ms,
        })
    }
}

/// 宿主签发给会话 owner 的独立生命周期能力。
pub struct Lifetime(pub Handler<(), ()>);
#[component_interface(
    namespace = "tools",
    name = "lifetime",
    version = 1,
    portable
)]
impl Lifetime {
    /// 在受管调用内关闭会话，等待进程树终止、真实回收及资源核销。
    pub async fn close(&self, ctx: CallContext) -> Result<ToolResult<()>> {
        (self.0)(ctx, ()).await
    }
}

type AccountingRef = ServiceRef<crate::resources::Accounting>;
type LspInput = (Vec<ServerConfig>, bool, AccountingRef);

/// app签发工厂；附件、语言后端和实现所有权均留在提供者。
pub struct Factory {
    /// 按精确名称与附件存储根取得内置工具绑定的回调。
    pub builtin: Handler<(String, PathValue), Binding>,
    /// 通过宿主语言后端准备源码并登记固定代次工具的回调。
    pub lua: Handler<(ToolSpec, String), Binding>,
    /// 按服务器设置、信任准入和宿主记账能力建立 LSP 会话的回调。
    pub lsp: Handler<LspInput, LspSession>,
}
#[component_interface(
    namespace = "tools",
    name = "factory",
    version = 1,
    portable
)]
impl Factory {
    /// 取得内置工具绑定；`root` 必须匹配 app 装配的唯一附件存储根。
    /// 执行服务通过 `ctx` 发布并绑定提供者代码 owner，持有对应注册回执。
    pub async fn builtin(
        &self,
        ctx: CallContext,
        name: String,
        root: PathValue,
    ) -> Result<ToolResult<Binding>> {
        (self.builtin)(ctx, (name, root)).await
    }
    /// 在同一 Application 的受管调用中准备 Lua 源码并返回固定代次绑定。
    /// 外围负责准备后的实时授权复核，执行服务持有对应注册回执。
    pub async fn prepare_lua(
        &self,
        ctx: CallContext,
        spec: ToolSpec,
        source: String,
    ) -> Result<ToolResult<Binding>> {
        (self.lua)(ctx, (spec, source)).await
    }
    /// 创建独立 LSP 会话，通过 `ctx` 在提供者代码 owner 下发布绑定及关闭能力。
    /// 调用方提供信任准入与资源记账能力；会话 owner 负责显式关闭。
    pub async fn lsp(
        &self,
        ctx: CallContext,
        settings: Vec<ServerConfig>,
        trusted: bool,
        accounting: AccountingRef,
    ) -> Result<ToolResult<LspSession>> {
        (self.lsp)(ctx, (settings, trusted, accounting)).await
    }
}

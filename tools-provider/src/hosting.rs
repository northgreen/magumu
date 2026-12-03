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
    pub spec: ToolSpec,
    pub executor: ServiceRef<Executor>,
}

/// LSP所有者持有此对象，关闭时撤销登记并排空服务器。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "tools.lsp_session", version = 1)]
pub struct LspSession {
    pub bindings: Vec<Binding>,
    pub lifetime: ServiceRef<Lifetime>,
}

/// 原生路径经统一PathValue传递。
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "tools.lsp_server", version = 1)]
pub struct ServerConfig {
    pub name: String,
    pub workspace: PathValue,
    pub language: String,
    pub program: String,
    pub args: Vec<String>,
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

pub struct Lifetime(pub Handler<(), ()>);
#[component_interface(
    namespace = "tools",
    name = "lifetime",
    version = 1,
    portable
)]
impl Lifetime {
    pub async fn close(&self, ctx: CallContext) -> Result<ToolResult<()>> {
        (self.0)(ctx, ()).await
    }
}

type AccountingRef = ServiceRef<crate::resources::Accounting>;
type LspInput = (Vec<ServerConfig>, bool, AccountingRef);

/// app签发工厂；附件、语言后端和实现所有权均留在提供者。
pub struct Factory {
    pub builtin: Handler<(String, PathValue), Binding>,
    pub lua: Handler<(ToolSpec, String), Binding>,
    pub lsp: Handler<LspInput, LspSession>,
}
#[component_interface(
    namespace = "tools",
    name = "factory",
    version = 1,
    portable
)]
impl Factory {
    pub async fn builtin(
        &self,
        ctx: CallContext,
        name: String,
        root: PathValue,
    ) -> Result<ToolResult<Binding>> {
        (self.builtin)(ctx, (name, root)).await
    }
    pub async fn prepare_lua(
        &self,
        ctx: CallContext,
        spec: ToolSpec,
        source: String,
    ) -> Result<ToolResult<Binding>> {
        (self.lua)(ctx, (spec, source)).await
    }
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

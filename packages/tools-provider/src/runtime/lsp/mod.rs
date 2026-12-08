//! 可信LSP目录装配；每个服务器串行会话，取消后回收整个连接。
mod query;
mod session;
mod transport;
use super::{Directory, Registration, Tool, ToolContext};
pub use crate::lsp::{Failure, Server, Settings};
use crate::resources::Accounting;
use crate::{Error, Result, ToolOutput};
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{LocalFuture, component_interface};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio::sync::Mutex;

fn fail(reason: Failure) -> Error {
    if reason == Failure::Cancelled {
        return Error::Cancelled;
    }
    Error::Lsp(reason)
}
struct Managed {
    settings: Server,
    session: Mutex<Option<session::Session>>,
    retired: Cell<bool>,
}

/// 生命周期对象由app持有，关闭先撤销工具，再排空并回收服务器。
pub struct Runtime {
    registrations: RefCell<Vec<Registration>>,
    servers: Vec<Rc<Managed>>,
}
#[component_interface(
    namespace = "tools",
    name = "lsp_runtime",
    version = 1,
    portable
)]
impl Runtime {
    /// 沿调用时的真实core上下文核销进程，完成后才允许app关闭。
    pub async fn close(
        &self,
        ctx: CallContext,
    ) -> composition_compat::Result<Result<()>> {
        self.registrations.borrow_mut().clear();
        for server in &self.servers {
            server.retired.set(true);
        }
        let mut result = Ok(());
        for server in &self.servers {
            let mut session = server.session.lock().await;
            if let Some(current) = session.as_mut() {
                match current.transport.close(&ctx).await {
                    Ok(()) => {
                        session.take();
                    }
                    Err(error) => {
                        result = Err(error);
                    }
                }
            }
        }
        Ok(result)
    }
}

/// accounting由外围按服务器生命周期签发，Run关联由其拥有者维护。
pub fn install(
    tools: &Directory,
    settings: Settings,
    trusted: bool,
    accounting: ServiceRef<Accounting>,
) -> Result<Runtime> {
    settings.validate()?;
    if !trusted && !settings.servers.is_empty() {
        return Err(Error::PermissionDenied(
            "LSP requires project trust".into(),
        ));
    }
    let servers: Vec<_> = settings
        .servers
        .into_iter()
        .map(|settings| {
            Rc::new(Managed {
                settings,
                session: Mutex::new(None),
                retired: Cell::new(false),
            })
        })
        .collect();
    let runtime = Runtime {
        registrations: RefCell::default(),
        servers,
    };
    if runtime.servers.is_empty() {
        return Ok(runtime);
    }
    for (name, method, provider) in [
        ("lsp.diagnostics", "textDocument/diagnostic", ""),
        (
            "lsp.definition",
            "textDocument/definition",
            "definitionProvider",
        ),
        (
            "lsp.references",
            "textDocument/references",
            "referencesProvider",
        ),
        ("lsp.hover", "textDocument/hover", "hoverProvider"),
        (
            "lsp.symbols",
            "textDocument/documentSymbol",
            "documentSymbolProvider",
        ),
    ] {
        runtime.registrations.borrow_mut().push(
            tools.register(
                crate::builtin::lsp_specs()
                    .into_iter()
                    .find(|spec| spec.name == name)
                    .expect("固定LSP工具声明"),
                LspTool {
                    servers: runtime.servers.clone(),
                    method,
                    provider,
                    accounting: accounting.clone(),
                },
            )?,
        );
    }
    Ok(runtime)
}

struct LspTool {
    servers: Vec<Rc<Managed>>,
    method: &'static str,
    provider: &'static str,
    accounting: ServiceRef<Accounting>,
}
impl Tool for LspTool {
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<ToolOutput>> {
        let servers = self.servers.clone();
        let method = self.method;
        let provider = self.provider;
        let accounting = self.accounting.clone();
        Box::pin(async move {
            let server = servers
                .iter()
                .find(|server| {
                    args["server"].as_str()
                        == Some(server.settings.name.as_str())
                })
                .ok_or_else(|| {
                    Error::InvalidArguments("unknown LSP server".into())
                })?;
            let root =
                super::paths::workspace_root(&server.settings.workspace)?;
            if server.retired.get() {
                return Err(fail(Failure::Retired));
            }
            if root != context.workspace {
                return Err(Error::PermissionDenied(
                    "LSP workspace mismatch".into(),
                ));
            }
            let path = context
                .resolve(args["path"].as_str().unwrap_or("").into(), false)
                .await?;
            context
                .progress(format!("LSP {}: waiting", server.settings.name))
                .await?;
            let mut session = tokio::select! {
                biased;
                _ = context.cancel.cancelled() => return Err(Error::Cancelled),
                guard = server.session.lock() => guard,
            };
            if server.retired.get() {
                return Err(fail(Failure::Retired));
            }
            context.cancelled()?;
            if let Some(current) = session.as_mut()
                && current.transport.is_closing()
            {
                current.transport.close(&context.caller).await?;
                session.take();
            }
            if session.is_none() {
                let mut settings = server.settings.clone();
                settings.workspace = root;
                // 登记和存入会话先整体完成，再开启可取消的协议握手。
                let transport = transport::Transport::spawn(
                    &settings,
                    &context.caller,
                    accounting,
                )
                .await?;
                *session = Some(session::Session::new(transport));
            }
            let current = session.as_mut().expect("刚建立会话");
            // 先保存回收责任；登记失败与核销失败均保留同一Transport。
            // 登记受理阶段整体排空，随后才观察协议请求的取消。
            if let Err(error) =
                current.transport.register(&context.caller).await
            {
                current.transport.close(&context.caller).await?;
                session.take();
                return Err(error);
            }
            let pending = async {
                if !current.initialized {
                    current.initialize(&server.settings).await?;
                }
                query::query(
                    current,
                    &path,
                    &context,
                    &server.settings.language,
                    method,
                    provider,
                    &args,
                )
                .await
            };
            let outcome = tokio::select! {
                biased;
                _ = context.cancel.cancelled() => Err(Error::Cancelled),
                result = tokio::time::timeout(
                    Duration::from_millis(server.settings.timeout_ms), pending,
                ) => result.unwrap_or_else(|_| Err(fail(Failure::Timeout))),
            };
            if outcome.is_err()
                && let Some(retired) = session.as_mut()
            {
                // 半帧、旧响应及初始化失败统一关闭连接并真实reap。
                retired.transport.close(&context.caller).await?;
                session.take();
            }
            ToolContext::output(outcome?)
        })
    }
}

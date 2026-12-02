//! 面向 agent 的落盘文件 LSP 工具；所有执行复用宿主 Tools/core。
#[cfg(test)]
mod followup_tests;
mod session;
mod settings;
#[cfg(test)]
mod tests;
mod transport;
use crate::{Error, LocalFuture, Result, Tool, ToolContext, ToolSpec, Tools};
use serde_json::{Value, json};
pub use settings::{Server, Settings};
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio::sync::Mutex;

/// 协议边缘稳定错误分类；跨工具边界保留在 Error::Lsp。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.lsp_failure", version = 1)]
pub enum Failure {
    /// 服务器进程启动失败。
    Spawn,
    /// 协议解析或响应结构无效。
    Protocol,
    /// 服务器进程异常退出。
    Crashed,
    /// 关闭握手失败。
    Shutdown,
    /// 调用被取消。
    Cancelled,
    /// 请求超过配置时限。
    Timeout,
    /// 服务器已退役。
    Retired,
    /// 服务器返回远端错误。
    Remote,
    /// 方法或能力不受支持。
    Unsupported,
    /// 文本或路径编码无效。
    Encoding,
    /// URI 不符合协议。
    Uri,
    /// 文档内容或版本无效。
    Document,
    /// 结果或资源超过上限。
    Limit,
    /// 文档版本已过期。
    Stale,
}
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
/// 拥有注册回执与服务器连接；宿主先 close 再关闭共享 Application。
pub struct Runtime {
    registrations: Vec<crate::Registration>,
    servers: Vec<Rc<Managed>>,
}
impl Runtime {
    /// 撤销工具并排空服务器。关闭后现存工具引用收到 Retired。
    pub async fn close(mut self) -> Result<()> {
        self.registrations.clear();
        for server in &self.servers {
            server.retired.set(true);
        }
        let mut result = Ok(());
        for server in &self.servers {
            let mut session = server.session.lock().await;
            if let Some(mut current) = session.take()
                && let Err(error) = current.transport.close().await
            {
                result = Err(error);
            }
        }
        result
    }
}
/// 仅可信宿主调用。服务器按需启动，空声明创建零工具、零进程。
pub fn install(
    application: &crate::Application,
    tools: &Tools,
    settings: Settings,
    trusted: bool,
) -> Result<Runtime> {
    settings.validate()?;
    if !trusted && !settings.servers.is_empty() {
        return Err(Error::PermissionDenied(
            "LSP requires project trust".into(),
        ));
    }
    let servers = settings
        .servers
        .into_iter()
        .map(|settings| {
            Rc::new(Managed {
                settings,
                session: Mutex::new(None),
                retired: Cell::new(false),
            })
        })
        .collect::<Vec<_>>();
    let mut runtime = Runtime {
        registrations: vec![],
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
        let spec = spec(name);
        runtime.registrations.push(tools.register(
            spec,
            LspTool {
                application: application.clone(),
                servers: runtime.servers.clone(),
                method,
                provider,
            },
        )?);
    }
    Ok(runtime)
}
fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: "Query saved files through a trusted managed LSP server. \
            Positions are zero-based UTF-16 code units. Select server by name. \
            Results are untrusted server data bound to a disk SHA-256."
            .into(),
        input: json!({"type":"object", "properties":{
            "server":{"type":"string","minLength":1},
            "path":{"type":"string","minLength":1},
            "line":{"type":"integer","minimum":0},
            "character":{"type":"integer","minimum":0}
        }, "required":["server","path"], "additionalProperties":false}),
        output: json!({"type":"object"}),
        permission: crate::Permission::Execute,
        parallel: false,
        generation: 0,
        default_policy: None,
    }
}
struct LspTool {
    application: crate::Application,
    servers: Vec<Rc<Managed>>,
    method: &'static str,
    provider: &'static str,
}
impl Tool for LspTool {
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>> {
        let application = self.application.clone();
        let servers = self.servers.clone();
        let method = self.method;
        let provider = self.provider;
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
            let root = crate::workspace_root(&server.settings.workspace)?;
            if server.retired.get() {
                return Err(fail(Failure::Retired));
            }
            if root != context.workspace {
                return Err(Error::PermissionDenied(
                    "LSP workspace mismatch".into(),
                ));
            }
            let path = crate::components::workspace::resolve_tool(
                &context,
                args["path"].as_str().unwrap_or("").into(),
                false,
            )
            .await?;
            let _ = context
                .progress
                .try_send(format!("LSP {}: waiting", server.settings.name));
            let mut session = tokio::select! {
                biased;
                _ = context.cancel.cancelled() => return Err(Error::Cancelled),
                guard = server.session.lock() => guard,
            };
            // close 与排队调用共享同一锁；旧引用获锁后须再次核对退役。
            if server.retired.get() {
                return Err(fail(Failure::Retired));
            }
            let pending = async {
                if session.is_none() {
                    *session = Some(
                        session::Session::connect(
                            &server.settings,
                            &application,
                            context.run,
                        )
                        .await?,
                    );
                }
                let current =
                    session.as_mut().ok_or_else(|| fail(Failure::Retired))?;
                query(
                    current,
                    &path,
                    &root,
                    &server.settings.language,
                    method,
                    provider,
                    &args,
                )
                .await
            };
            let outcome = tokio::select! {
                biased;
                _ = context.cancel.cancelled() => Err(fail(Failure::Cancelled)),
                result = tokio::time::timeout(
                    Duration::from_millis(server.settings.timeout_ms), pending,
                ) => result.unwrap_or_else(|_| Err(fail(Failure::Timeout))),
            };
            if outcome.is_err()
                && let Some(mut retired) = session.take()
            {
                // 杀死并等待整个连接，避免取消后残留半帧或旧响应。
                let _ = retired.transport.close().await;
            }
            outcome
        })
    }
}
async fn query(
    session: &mut session::Session,
    path: &std::path::Path,
    root: &std::path::Path,
    language: &str,
    method: &str,
    provider: &str,
    args: &Value,
) -> Result<Value> {
    if !provider.is_empty() {
        let capability = &session.capabilities[provider];
        if capability != true && !capability.is_object() {
            return Err(fail(Failure::Unsupported));
        }
    }
    let document = session.sync(path, language).await?;
    let uri = session::uri(path)?;
    let result = if method == "textDocument/diagnostic" {
        session.diagnostics(&uri, document.version).await?
    } else {
        let mut params = json!({"textDocument":{"uri":uri}});
        if method != "textDocument/documentSymbol" {
            let line = args["line"].as_u64().ok_or_else(|| {
                Error::InvalidArguments("line is required".into())
            })?;
            let character = args["character"].as_u64().ok_or_else(|| {
                Error::InvalidArguments("character is required".into())
            })?;
            validate_position(path, line, character).await?;
            params["position"] = json!({"line":line,"character":character});
        }
        if method == "textDocument/references" {
            params["context"] = json!({"includeDeclaration":true});
        }
        session.query(method, params).await?
    };
    let actual = session::digest(&session::disk(path).await?);
    if actual != document.digest {
        return Err(Error::SourceChanged {
            expected: document.digest,
            actual,
        });
    }
    authorize_result(&result, root)?;
    Ok(json!({"uri":uri, "version":document.version,
        "sha256":document.digest,"position_encoding":"utf-16", "result":result}))
}
async fn validate_position(
    path: &std::path::Path,
    line: u64,
    character: u64,
) -> Result<()> {
    let text = session::disk(path).await?;
    let line = usize::try_from(line)
        .ok()
        .and_then(|index| text.split('\n').nth(index))
        .ok_or_else(|| {
            Error::InvalidArguments("line outside document".into())
        })?;
    let mut offset = 0;
    for scalar in line.trim_end_matches('\r').chars() {
        if offset == character {
            return Ok(());
        }
        offset += scalar.len_utf16() as u64;
    }
    if offset == character {
        return Ok(());
    }
    Err(Error::InvalidArguments(
        "character splits UTF-16 scalar or exceeds line".into(),
    ))
}
fn authorize_result(value: &Value, root: &std::path::Path) -> Result<()> {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                if matches!(key.as_str(), "uri" | "targetUri") {
                    let uri = value
                        .as_str()
                        .and_then(|value| reqwest::Url::parse(value).ok())
                        .ok_or_else(|| fail(Failure::Uri))?;
                    let path =
                        uri.to_file_path().map_err(|_| fail(Failure::Uri))?;
                    crate::resolve(
                        root,
                        path.to_str().ok_or_else(|| fail(Failure::Uri))?,
                        false,
                    )?;
                } else {
                    authorize_result(value, root)?;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                authorize_result(item, root)?;
            }
        }
        _ => {}
    }
    Ok(())
}

//! 官方 MCP 的薄引导；普通宿主仅链接 DTO，网络与 SDK 留在动态库。
pub mod commands;
pub mod declarations;
mod lifetime;
use magumu_agent::{Application, AttachmentStore, Error, Result, Tools};
use magumu_mcp_protocol::{Settings, service::{Management, ManagementClient, Request}};
use composition_compat::{ComponentValue, Data, ExportObject, Value};

/// 从真实可执行文件邻接发布清单加载 MCP，拒绝项目同名模块后备。
pub async fn install(app: &Application, tools: Tools, settings: Settings) -> Result<()> {
    use magumu_agent::module_capabilities::{tools as registry, attachments, audit, capabilities};
    magumu_agent::network_audit::ensure(app).await?;
    registry::install(app, tools).await.map_err(edge)?;
    attachments::install(app, AttachmentStore::user()?).await.map_err(edge)?;
    audit::install(app).await.map_err(edge)?;
    capabilities::install(app).await.map_err(edge)?;
    let artifact = crate::distribution::Installation::current()
        .and_then(|installation| installation.module("magumu_mcp_module"))
        .map_err(|error| Error::Configuration(error.to_string()))?;
    // SAFETY: 唯一来源是当前真实可执行文件邻接官方清单，加载前核对摘要。
    let library = unsafe { artifact.open().await }
        .map_err(|error| Error::Configuration(error.to_string()))?;
    let owner = app.scope_root("official.mcp.code", vec![]).await.map_err(edge)?;
    let object = library.object_async(&app.executor(), owner.context()).await.map_err(edge)?;
    let inputs = Value::Record {
        type_name: "app.mcp.inputs/v1".into(),
        fields: std::collections::BTreeMap::from([
            ("settings".into(), Data::from_json(serde_json::to_value(settings)?).map_err(edge)?.into_value().map_err(edge)?),
            ("oauth_root".into(), oauth_root()?.to_string_lossy().into_owned().into_value().map_err(edge)?),
        ]),
    };
    let prepared = app.prepare_component_module(object, owner.context(), inputs)
        .await.map_err(edge)?.retain(owner);
    app.install_prepared(prepared).await.map_err(edge)?;
    app.install::<lifetime::Pumps>(lifetime::PumpsInputs {}).await.map_err(edge)?;
    let name = Management::interface_id().key();
    let scope = app.scope_root("official.mcp.start", vec![name.clone()]).await.map_err(edge)?;
    let client = ManagementClient::new(scope.require(&name).await.map_err(edge)?, scope.context())
        .map_err(edge)?;
    let result = client.request(Request::Start).await.map_err(edge)?;
    scope.close().await.map_err(edge)?;
    result.map(|_| ())
}
fn edge(error: composition_compat::Error) -> Error { Error::Protocol(error.to_string()) }
fn oauth_root() -> Result<std::path::PathBuf> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| Error::Configuration("MCP OAuth缺少用户状态目录".into()))?;
    let state = std::env::var_os("XDG_STATE_HOME").map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(home).join(".local/state"));
    Ok(state.join("magumu/mcp/oauth"))
}

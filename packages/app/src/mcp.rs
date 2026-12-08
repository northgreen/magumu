//! 官方 MCP 的薄引导；普通宿主仅链接 DTO，网络与 SDK 留在动态库。
pub mod commands;
pub mod declarations;
mod lifetime;
use composition_compat::{ComponentValue, Data};
pub use lifetime::Runtime;
use magumu_mcp_protocol::{Settings, service::Inputs};
use magumu_run_controller::{
    Application, AttachmentStore, Error, Result, Tools,
};

/// 从真实可执行文件邻接发布清单加载 MCP，拒绝项目同名模块后备。
pub async fn install(
    app: &Application,
    tools: Tools,
    settings: Settings,
) -> Result<Runtime> {
    use magumu_run_controller::module_capabilities::{
        attachments, audit, capabilities, tools as registry,
    };
    magumu_run_controller::network_audit::ensure(app).await?;
    registry::install(app, tools).await.map_err(edge)?;
    attachments::install(app, AttachmentStore::user()?)
        .await
        .map_err(edge)?;
    audit::install(app).await.map_err(edge)?;
    capabilities::install(app).await.map_err(edge)?;
    let artifact = crate::distribution::Installation::current()
        .and_then(|installation| installation.module("magumu_mcp_module"))
        .map_err(|error| Error::Configuration(error.to_string()))?;
    // SAFETY: 唯一来源是当前真实可执行文件邻接官方清单，加载前核对摘要。
    let library = unsafe { artifact.open().await }
        .map_err(|error| Error::Configuration(error.to_string()))?;
    let owner = app
        .scope_root("official.mcp.code", vec![])
        .await
        .map_err(edge)?;
    let object = library
        .object_async(&app.executor(), owner.context())
        .await
        .map_err(edge)?;
    let inputs = Inputs {
        settings: Data::from_json(serde_json::to_value(settings)?)
            .map_err(edge)?,
        oauth_root: oauth_root()?.to_string_lossy().into_owned(),
    }
    .into_value()
    .map_err(edge)?;
    let prepared = app
        .prepare_component_module(object, owner.context(), inputs)
        .await
        .map_err(edge)?
        .retain(owner.clone());
    let component = app.install_prepared(prepared).await.map_err(edge)?;
    Runtime::start(app, component, owner, library).await
}
fn edge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
fn oauth_root() -> Result<std::path::PathBuf> {
    let directories = crate::sources::UserDirectories::discover()
        .map_err(|error| Error::Configuration(error.to_string()))?;
    Ok(oauth_root_in(&directories))
}

fn oauth_root_in(
    directories: &crate::sources::UserDirectories,
) -> std::path::PathBuf {
    directories.state.join("mcp/oauth")
}

#[cfg(test)]
mod paths_tests {
    use super::*;
    use crate::sources::{Platform, UserDirectories};

    #[test]
    fn oauth_uses_platform_state_without_requiring_home() {
        let root = tempfile::tempdir().unwrap();
        let cases = [
            (
                Platform::Unix,
                vec![
                    ("XDG_CONFIG_HOME", root.path().join("config")),
                    ("XDG_STATE_HOME", root.path().join("state")),
                    ("XDG_CACHE_HOME", root.path().join("cache")),
                ],
            ),
            (
                Platform::Windows,
                vec![
                    ("APPDATA", root.path().join("roaming")),
                    ("LOCALAPPDATA", root.path().join("local")),
                ],
            ),
        ];
        for (platform, values) in cases {
            let directories = UserDirectories::resolve(platform, |key| {
                values
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, path)| path.as_os_str().to_owned())
            })
            .unwrap();
            assert_eq!(
                oauth_root_in(&directories),
                directories.state.join("mcp/oauth"),
            );
        }
    }
}

//! 静态可信MCP声明的组合根，复用应用工具目录和附件存储。
pub mod commands;
pub mod declarations;
use magumu_agent::{Application, AttachmentStore, Result, Tools};
use magumu_mcp::{
    Settings,
    bridge::Bridge,
    component::{McpService, McpServiceInputs},
};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

/// 安装独立MCP服务；显式enabled的可信静态服务器才自动启动。
pub async fn install(app: &Application, tools: Tools, settings: Settings) -> Result<()> {
    let bridge = Rc::new(Bridge::new(tools, AttachmentStore::user()?));
    magumu_agent::network_audit::ensure(app).await?;
    bridge.install_audit(app.clone());
    bridge.set_oauth_root(oauth_root()?);
    app.install::<McpService>(McpServiceInputs {
        bridge: bridge.clone(),
        settings: Rc::new(std::cell::RefCell::new(settings.clone())),
    })
    .await
    .map_err(|_| magumu_agent::Error::Protocol("MCP组件安装失败".into()))?;
    for (name, server) in settings.servers {
        if !server.enabled {
            continue;
        }
        if server.oauth.is_some() {
            // 授权必须由用户显式发起，启动绝不打开浏览器或创建授权码请求。
            continue;
        }
        if !server.connection.missing_environment().is_empty() {
            tracing::warn!(
                event = "mcp_credentials_missing",
                "MCP服务器保持停用；请设置声明的环境变量后手动连接"
            );
            continue;
        }
        bridge
            .prepare(name.clone(), &server.connection, &CancellationToken::new())
            .await?;
        bridge.approve(&name)?;
    }
    bridge.ready().await
}

fn oauth_root() -> Result<std::path::PathBuf> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| magumu_agent::Error::Configuration("MCP OAuth缺少用户状态目录".into()))?;
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(home).join(".local/state"));
    Ok(state.join("magumu/mcp/oauth"))
}

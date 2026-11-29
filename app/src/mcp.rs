//! 静态可信MCP声明的组合根，复用应用工具目录和附件存储。
pub mod commands;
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
    app.install::<McpService>(McpServiceInputs {
        bridge: bridge.clone(),
        settings: settings.clone(),
    })
    .await
    .map_err(|_| magumu_agent::Error::Protocol("MCP组件安装失败".into()))?;
    for (name, server) in settings.servers {
        if !server.enabled {
            continue;
        }
        if server
            .stdio
            .environment
            .values()
            .any(|key| std::env::var_os(key).is_none())
        {
            tracing::warn!(
                event = "mcp_credentials_missing",
                "MCP服务器保持停用；请设置声明的环境变量后手动连接"
            );
            continue;
        }
        bridge
            .connect(name.clone(), &server.stdio, &CancellationToken::new())
            .await?;
        bridge.approve(&name)?;
    }
    bridge.ready().await
}

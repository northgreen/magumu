//! MCP管理门面和受管会话回收；普通工具无法获得管理入口。
use crate::bridge::Bridge;
use composition_compat::{Effect, GuestContext, LocalExecutor, Value, component_interface};
use magumu_agent::{Result, ToolSpec};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

/// 可信组合根安装的MCP管理服务，所有者负责最终排空。
#[derive(composition_host::Component)]
#[component(initialize = initialize)]
pub struct McpService {
    /// 唯一工具目录、附件存储和服务器会话集合。
    #[input]
    pub bridge: Rc<Bridge>,
}

#[component_interface(namespace = "app", name = "mcp", version = 1)]
impl McpService {
    /// 显式批准当前候选；不会修改角色或任务的工具上限。
    pub fn approve(&self, server: String) -> composition_compat::Result<Result<Vec<ToolSpec>>> {
        Ok(self.bridge.approve(&server))
    }

    /// 取得新候选并立即撤回已删除或修改的工具代次。
    pub async fn refresh(
        &self,
        server: String,
    ) -> composition_compat::Result<Result<Vec<ToolSpec>>> {
        Ok(self
            .bridge
            .refresh(&server, &CancellationToken::new())
            .await)
    }

    /// 关闭先撤回注册，已接受调用排空后才关闭真实进程。
    pub async fn close(&self, server: String) -> composition_compat::Result<Result<()>> {
        Ok(self.bridge.close(&server).await)
    }
}

async fn initialize(
    instance: McpService,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<McpService> {
    let bridge = instance.bridge.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let bridge = bridge.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| Box::pin(close(bridge))),
            ))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    Ok(instance)
}

async fn close(bridge: Rc<Bridge>) -> composition_compat::Result<()> {
    bridge
        .close_all()
        .await
        .map_err(|_| composition_compat::Error::Script("MCP会话回收失败".into()))
}

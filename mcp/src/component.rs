//! MCP管理门面和受管会话回收；普通工具无法获得管理入口。
use crate::bridge::Bridge;
use composition_compat::{Effect, GuestContext, LocalExecutor, Value, component_interface};
use magumu_agent::{Result, ToolSpec};
use std::{cell::RefCell, rc::Rc};
use tokio_util::sync::CancellationToken;

/// 可信组合根安装的MCP管理服务，所有者负责最终排空。
#[derive(composition_host::Component)]
#[component(initialize = initialize)]
pub struct McpService {
    /// 唯一工具目录、附件存储和服务器会话集合。
    #[input]
    pub bridge: Rc<Bridge>,
    /// 由可信配置Reader提供的服务器声明，不接受远端覆盖。
    #[input]
    pub settings: crate::Settings,
}

#[component_interface(namespace = "app", name = "mcp", version = 1)]
impl McpService {
    /// 显式批准当前候选；不会修改角色或任务的工具上限。
    pub async fn approve(
        &self,
        server: String,
    ) -> composition_compat::Result<Result<Vec<ToolSpec>>> {
        let approved = self.bridge.approve(&server);
        if approved.is_ok() {
            self.bridge
                .ready()
                .await
                .map_err(|_| composition_compat::Error::Script("MCP工具发布失败".into()))?;
        }
        Ok(approved)
    }

    /// 已声明的服务器名称；查询本身不会启动程序或发现远端目录。
    pub fn servers(&self) -> composition_compat::Result<Vec<String>> {
        Ok(self.settings.servers.keys().cloned().collect())
    }

    /// 用户明确选择声明后才启动；候选需另行approve。
    pub async fn open(&self, server: String) -> composition_compat::Result<Result<Vec<ToolSpec>>> {
        let Some(settings) = self.settings.servers.get(&server) else {
            return Ok(Err(magumu_agent::Error::Unknown("MCP服务器".into())));
        };
        Ok(self
            .bridge
            .prepare(server, &settings.connection, &CancellationToken::new())
            .await)
    }

    /// 用户显式列出资源元数据，游标只传回原服务器。
    pub async fn resources(
        &self,
        server: String,
        cursor: Option<String>,
    ) -> composition_compat::Result<Result<crate::material::Page>> {
        Ok(self
            .bridge
            .resources(&server, cursor, &CancellationToken::new())
            .await)
    }

    /// 只读取用户明确指定的服务器URI，不进行本地路径解释。
    pub async fn resource(
        &self,
        server: String,
        uri: String,
    ) -> composition_compat::Result<Result<Vec<crate::material::ResourceContent>>> {
        Ok(self
            .bridge
            .resource(&server, uri, &CancellationToken::new())
            .await)
    }

    /// 列出外部提示词元数据；服务器instructions绝无system注入。
    pub async fn prompts(
        &self,
        server: String,
        cursor: Option<String>,
    ) -> composition_compat::Result<Result<crate::material::Page>> {
        Ok(self
            .bridge
            .prompts(&server, cursor, &CancellationToken::new())
            .await)
    }

    /// 展开用户选择的提示词，参数保持键值数据。
    pub async fn prompt(
        &self,
        server: String,
        name: String,
        arguments: std::collections::BTreeMap<String, String>,
    ) -> composition_compat::Result<Result<Vec<crate::material::PromptMessage>>> {
        Ok(self
            .bridge
            .prompt(&server, name, arguments, &CancellationToken::new())
            .await)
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
    let cancel = CancellationToken::new();
    let task = Rc::new(RefCell::new(None));
    let cleanup_cancel = cancel.clone();
    let cleanup_task = task.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let bridge = bridge.clone();
        let cancel = cleanup_cancel.clone();
        let task = cleanup_task.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| Box::pin(close(bridge, cancel, task))),
            ))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    let maintained = instance.bridge.clone();
    *task.borrow_mut() = Some(tokio::task::spawn_local(composition_compat::in_context(
        owner,
        async move {
            maintained.maintain(cancel).await;
        },
    )));
    Ok(instance)
}

type Maintenance = Rc<RefCell<Option<tokio::task::JoinHandle<()>>>>;
async fn close(
    bridge: Rc<Bridge>,
    cancel: CancellationToken,
    task: Maintenance,
) -> composition_compat::Result<()> {
    cancel.cancel();
    let task = task.borrow_mut().take();
    if let Some(task) = task {
        task.await
            .map_err(|_| composition_compat::Error::Script("MCP目录维护任务失败".into()))?;
    }
    bridge
        .close_all()
        .await
        .map_err(|_| composition_compat::Error::Script("MCP会话回收失败".into()))
}

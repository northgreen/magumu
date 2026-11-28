//! 可信宿主专用的 ACP 入口；stdio 所有权通过 core 调用保持。
use composition_compat::component_interface;
use composition_host::Application;
use magumu_agent::Client;
use std::cell::Cell;

/// 独占 stdio 的 provider 能力，普通模型和工具应无法获取此接口。
pub const INTERFACE: &str = "agent.acp_provider/v1";

/// 无界面入口；单次安装只允许领取一次 stdio。
#[derive(composition_host::Component)]
pub struct Provider {
    #[input]
    client: Client,
    #[input]
    taken: Cell<bool>,
}

#[component_interface(namespace = "agent", name = "acp_provider", version = 1)]
impl Provider {
    /// 使用可信启动参数运行连接，返回前排空本连接的真实执行。
    pub async fn stdio(
        &self,
        workspace: magumu_agent::protocol::PathValue,
        role: String,
        model: String,
    ) -> composition_compat::Result<magumu_agent::Result<()>> {
        if self.taken.replace(true) {
            return Ok(Err(magumu_agent::Error::Protocol(
                "ACP stdio入口已领取".into(),
            )));
        }
        let workspace = workspace.try_into()?;
        Ok(
            crate::serve_stdio(self.client.clone(), workspace, role, model)
                .await
                .map_err(|_| magumu_agent::Error::Protocol("ACP连接结束时发生协议错误".into())),
        )
    }
}

/// 装配在现有 Application 中，持有现有 Coordinator 的可信 Client。
pub async fn install(application: &Application, client: Client) -> composition_compat::Result<()> {
    application
        .install::<Provider>(ProviderInputs {
            client,
            taken: Cell::new(false),
        })
        .await?;
    Ok(())
}

/// 通过生成客户端进入 core；调用结束后显式关闭拥有连接的作用域。
pub async fn run(
    client: Client,
    workspace: std::path::PathBuf,
    role: String,
    model: String,
) -> magumu_agent::Result<()> {
    let application = client.application();
    install(&application, client).await.map_err(foreign)?;
    let scope = application
        .scope("acp-stdio", vec![INTERFACE.into()])
        .await
        .map_err(foreign)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(foreign)?;
        let provider = ProviderClient::new(object, scope.context()).map_err(foreign)?;
        provider
            .stdio(workspace.into(), role, model)
            .await
            .map_err(foreign)?
    }
    .await;
    let closed = scope.close().await.map_err(foreign);
    result.and(closed)
}

fn foreign(error: composition_compat::Error) -> magumu_agent::Error {
    magumu_agent::Error::Protocol(error.to_string())
}

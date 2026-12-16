//! 可信 CLI 的薄接线；stdio 与协调器能力都由原 core 作用域持有。
use composition_compat::component_interface;
use composition_host::{Application, InstalledComponent};
use magumu_acp_protocol::ByteTransport;
use magumu_run_controller::{
    ActorClient, module_capabilities::coordinator::CoordinatorClient,
};
use std::cell::Cell;

/// 可信 stdio 独占入口。
pub const INTERFACE: &str = "agent.acp_provider/v1";
/// 原 Client 的宿主接线，协议实现只存在于 DLL。
#[derive(composition_host::Component)]
pub struct Provider {
    #[input]
    client: ActorClient,
    #[input]
    taken: Cell<bool>,
    #[input]
    module: crate::ModuleLocation,
    #[inject]
    coordinator: CoordinatorClient,
}
#[component_interface(namespace = "agent", name = "acp_provider", version = 1)]
impl Provider {
    /// 在真实调用域内加载模块，并等待本连接的原执行排空。
    pub async fn stdio(
        &self,
        context: composition_compat::GuestContext,
        workspace: magumu_session_api::protocol::PathValue,
        role: String,
        model: String,
    ) -> composition_compat::Result<magumu_session_api::Result<()>> {
        if self.taken.replace(true) {
            return Ok(Err(magumu_run_controller::Error::Protocol(
                "ACP stdio入口已领取".into(),
            )));
        }
        let app = self.client.application();
        let loaded = crate::loader::Loaded::open(&app, &self.module)
            .await
            .map_err(|error| {
                composition_compat::Error::InvalidOperation(error.to_string())
            })?;
        let result = async {
            let endpoint = crate::stdio::open(&app)?;
            let result =
                async {
                    let scope = app
                        .scope_in(&context, "acp-stdio-protocol", vec![])
                        .await
                        .map_err(foreign)?;
                    let result =
                        async {
                            let session = self
                                .coordinator
                                .in_context(scope.context())
                                .open()
                                .await
                                .map_err(foreign)?;
                            loaded.client.in_context(scope.context()).serve(
                        loaded.transport(endpoint.clone())?,
                        composition_compat::portable::ServiceRef::new(
                            session.object,
                        )
                        .map_err(foreign)?,
                        workspace,
                        role,
                        model,
                    )
                    .await
                    .map_err(foreign)?
                        }
                        .await;
                    result.and(scope.close().await.map_err(foreign))
                }
                .await;
            result.and(endpoint.close().await)
        }
        .await;
        Ok(result.and(loaded.close().await))
    }
}
/// The stdio entry and its private coordinator binding, in ownership order.
pub struct InstalledEntry {
    provider: InstalledComponent,
    coordinator: InstalledComponent,
}

impl InstalledEntry {
    /// Identities of the stdio provider and its coordinator binding.
    pub fn components(&self) -> [composition_core::FiberId; 2] {
        [self.provider.component, self.coordinator.component]
    }

    /// Drain the provider before releasing its coordinator binding.
    pub async fn retire(self) -> composition_compat::Result<()> {
        self.provider.retire().await?;
        self.coordinator.retire().await
    }
}

/// 原 Actor 是唯一业务协调器。
pub async fn install(
    app: &Application,
    client: ActorClient,
    module: crate::ModuleLocation,
) -> composition_compat::Result<InstalledEntry> {
    let coordinator =
        magumu_run_controller::module_capabilities::coordinator::install(
            app,
            client.clone(),
        )
        .await?;
    let provider = app
        .install::<Provider>(ProviderInputs {
            client,
            taken: Cell::new(false),
            module,
        })
        .await;
    match provider {
        Ok(provider) => Ok(InstalledEntry {
            provider,
            coordinator,
        }),
        Err(error) => {
            coordinator.retire().await?;
            Err(error)
        }
    }
}
/// CLI 只访问可信入口，连接结束后显式关闭所属 Scope。
pub async fn run_with_module(
    client: ActorClient,
    workspace: std::path::PathBuf,
    role: String,
    model: String,
    module: crate::ModuleLocation,
) -> magumu_run_controller::Result<()> {
    let app = client.application();
    let entry = install(&app, client, module).await.map_err(foreign)?;
    let result = run_installed(&app, workspace, role, model).await;
    result.and(entry.retire().await.map_err(foreign))
}

/// Run the stdio entry after the product has installed its provider.
pub async fn run_installed(
    app: &Application,
    workspace: std::path::PathBuf,
    role: String,
    model: String,
) -> magumu_run_controller::Result<()> {
    let scope = app
        .scope("acp-stdio", vec![INTERFACE.into()])
        .await
        .map_err(foreign)?;
    let result = async {
        let provider = ProviderClient::new(
            scope.require(INTERFACE).await.map_err(foreign)?,
            scope.context(),
        )
        .map_err(foreign)?;
        provider
            .stdio(workspace.into(), role, model)
            .await
            .map_err(foreign)?
    }
    .await;
    result.and(scope.close().await.map_err(foreign))
}
fn foreign(error: impl std::fmt::Display) -> magumu_run_controller::Error {
    magumu_run_controller::Error::Protocol(error.to_string())
}

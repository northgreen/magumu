//! ApplicationRoot 显式持有的 MCP 生存期；先排空长调用，再冻结组件图。
use super::edge;
use composition_compat::ExportObject;
use magumu_mcp_protocol::service::{
    Management, ManagementClient, Request, Response,
};
use magumu_run_controller::{Application, Result};
#[cfg(test)]
#[path = "lifetime_tests.rs"]
mod tests;
type Task =
    tokio::task::JoinHandle<composition_compat::Result<Result<Response>>>;
struct Pumps {
    scope: composition_host::Scope,
    client: ManagementClient,
    tasks: Vec<Task>,
}
impl Pumps {
    async fn open(app: &Application) -> Result<Self> {
        let name = Management::interface_id().key();
        let scope = app
            .scope_root("official.mcp.pumps", vec![name.clone()])
            .await
            .map_err(edge)?;
        let client = ManagementClient::new(
            scope.require(&name).await.map_err(edge)?,
            scope.context(),
        )
        .map_err(edge)?;
        let mut tasks = Vec::new();
        for request in [Request::AuditPump, Request::Pump] {
            let client = client.clone();
            tasks.push(tokio::task::spawn_local(async move {
                client.request(request).await
            }));
        }
        Ok(Self {
            scope,
            client,
            tasks,
        })
    }
    async fn close(self) -> Result<()> {
        let mut failure = self
            .client
            .request(Request::Stop)
            .await
            .map_err(edge)
            .and_then(|result| result)
            .err();
        for task in self.tasks {
            let result = task
                .await
                .map_err(|error| {
                    magumu_run_controller::Error::Protocol(error.to_string())
                })
                .and_then(|result| result.map_err(edge))
                .and_then(|result| result);
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        if let Err(error) = self.scope.close().await.map_err(edge) {
            failure.get_or_insert(error);
        }
        failure.map_or(Ok(()), Err)
    }
}
/// 原组合根持有的运行句柄；必须在 Application::shutdown 冻结依赖前关闭。
///
/// Drop 无法执行异步排空，因此所有前台错误出口也须调用 close。
pub struct Runtime {
    pumps: Pumps,
    component: composition_host::InstalledComponent,
    code: composition_host::Scope,
    library: composition_native::NativeLibrary,
}
impl Runtime {
    #[cfg(test)]
    pub(super) fn image_path(&self) -> std::path::PathBuf {
        self.library.image_path().unwrap().to_owned()
    }
    pub(super) async fn start(
        app: &Application,
        component: composition_host::InstalledComponent,
        code: composition_host::Scope,
        library: composition_native::NativeLibrary,
    ) -> Result<Self> {
        let pumps = Pumps::open(app).await?;
        let runtime = Self {
            pumps,
            component,
            code,
            library,
        };
        let started = runtime
            .pumps
            .client
            .request(Request::Start)
            .await
            .map_err(edge)
            .and_then(|result| result);
        if let Err(error) = started {
            runtime.close().await?;
            return Err(error);
        }
        Ok(runtime)
    }
    /// 停止目录维护，排空传输与审计，撤回组件并等待 DLL 代码租约归还。
    pub async fn close(self) -> Result<()> {
        let mut failure = self.pumps.close().await.err();
        for result in [
            self.component.retire().await.map_err(edge),
            self.code.close().await.map_err(edge),
            self.library.drain().await.map_err(edge),
        ] {
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

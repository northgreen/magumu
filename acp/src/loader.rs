//! 独立 DLL 的惰性装配；每条连接隔离发布域，复用原 Application。
use composition_compat::{ComponentValue, ExportObject, portable::ServiceRef};
use composition_core::{RealmId, View};
use composition_host::{Application, Scope};
use composition_native::NativeLibrary;
use magumu_acp_protocol::{Acp, AcpClient};
use magumu_agent::{Error, Result};

/// 每条连接独享发布域、代码代次及真实回收所有权。
pub struct Loaded {
    /// SDK 无关的固定调用表。
    pub client: AcpClient,
    scope: Scope,
    owner: Scope,
    library: NativeLibrary,
    application: Application,
}
#[derive(ComponentValue)]
#[component_value(name = "agent.acp_module.inputs", version = 1)]
struct Inputs {}
impl Loaded {
    /// 冻结映像用于验收物理卸载；该路径始终留在宿主。
    pub fn image_path(&self) -> Option<&std::path::Path> {
        self.library.image_path()
    }
    /// 默认加载程序邻接动态库，可信环境可显式覆盖。
    pub async fn open(app: &Application) -> Result<Self> {
        let path = match std::env::var_os("MAGUMU_ACP_MODULE") {
            Some(path) => std::path::PathBuf::from(path),
            None => std::env::current_exe()?.with_file_name(format!(
                "{}magumu_acp_module{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX,
            )),
        };
        // SAFETY: 受信分发模块通过稳定 C ABI 在模块专属线程执行。
        let library =
            unsafe { NativeLibrary::open_isolated(&path, None).await }.map_err(foreign)?;
        let owner = private_owner(app, &library).await?;
        let assembled = assemble(app, &owner, &library).await;
        match assembled {
            Ok((scope, client)) => Ok(Self {
                client,
                scope,
                owner,
                library,
                application: app.clone(),
            }),
            Err(error) => {
                let closed = owner.close().await.map_err(foreign);
                let released = release(library).await;
                closed.and(released)?;
                Err(error)
            }
        }
    }
    /// 发布限域字节端点，代码owner属于本连接宿主Scope。
    pub fn transport(
        &self,
        endpoint: std::rc::Rc<crate::endpoint::Endpoint>,
    ) -> Result<ServiceRef<magumu_acp_protocol::Transport>> {
        let context = composition_compat::portable::CallContext::local(
            self.scope.context(),
            self.scope.context(),
            self.application.executor(),
        );
        let transport = magumu_acp_protocol::Transport(endpoint);
        ServiceRef::new(
            context
                .publish(std::rc::Rc::new(transport))
                .map_err(foreign)?,
        )
        .map_err(foreign)
    }
    /// 排空消费域及完整模块所有权树后才能释放映像。
    pub async fn close(self) -> Result<()> {
        let Self {
            client,
            scope,
            owner,
            library,
            ..
        } = self;
        drop(client);
        let consumed = scope.close().await.map_err(foreign);
        let closed = owner.close().await.map_err(foreign);
        let released = release(library).await;
        consumed.and(closed).and(released)
    }
}
async fn private_owner(app: &Application, library: &NativeLibrary) -> Result<Scope> {
    let realm = RealmId::new();
    let mut view = View::default();
    for contract in [library.contract().clone(), Acp::contract()] {
        let name = app
            .interfaces()
            .declare_contract(contract)
            .map_err(foreign)?;
        let key = app.interfaces().service_key(&name).map_err(foreign)?;
        view = view.isolate_service(key, realm);
    }
    app.scope_view("acp-module-owner", vec![], view)
        .await
        .map_err(foreign)
}
async fn assemble(
    app: &Application,
    owner: &Scope,
    library: &NativeLibrary,
) -> Result<(Scope, AcpClient)> {
    let native = library.clone();
    app.provide_in(
        &owner.context(),
        library.contract().clone(),
        vec![],
        move |owner, executor| {
            let native = native.clone();
            Box::pin(async move { native.object_async(&executor, owner).await })
        },
    )
    .await
    .map_err(foreign)?;
    let root = library.contract().interface.key();
    let prepare = app
        .scope_in(&owner.context(), "acp-prepare", vec![root.clone()])
        .await
        .map_err(foreign)?;
    let prepared = async {
        let object = prepare.require(&root).await.map_err(foreign)?;
        app.prepare_component_module(
            object,
            prepare.context(),
            Inputs {}.into_value().map_err(foreign)?,
        )
        .await
        .map_err(foreign)
    }
    .await;
    let closed = prepare.close().await.map_err(foreign);
    let prepared = prepared.and_then(|value| closed.map(|()| value))?;
    app.install_prepared_in(&owner.context(), prepared)
        .await
        .map_err(foreign)?;
    let scope = app
        .scope_in(
            &owner.context(),
            "acp-connection",
            vec!["agent.acp/v1".into()],
        )
        .await
        .map_err(foreign)?;
    let client = AcpClient::new(
        scope.require("agent.acp/v1").await.map_err(foreign)?,
        scope.context(),
    )
    .map_err(foreign)?;
    Ok((scope, client))
}
async fn release(library: NativeLibrary) -> Result<()> {
    library.drain().await.map_err(foreign)?;
    if library.live_instances() != 0 {
        return Err(Error::Protocol("ACP模块仍持活动实例".into()));
    }
    library
        .try_close()
        .map_err(|_| Error::Protocol("ACP模块仍持代码租约".into()))
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Protocol(error.to_string())
}

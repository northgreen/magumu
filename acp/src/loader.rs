//! 独立 DLL 的惰性装配；普通配置发现无需启动协议实现。
use composition_compat::{ComponentValue, portable::ServiceRef};
use composition_host::{Application, ComponentAssembly};
use composition_native::NativeLibrary;
use magumu_acp_protocol::{Acp, AcpClient};
use magumu_agent::{Error, Result};

/// 每次连接独享的模块激活及回收所有权。
pub struct Loaded {
    /// 只公开固定调用表。
    pub client: AcpClient,
    scope: composition_host::Scope,
    component: composition_host::InstalledComponent,
    service: composition_host::Service,
    library: NativeLibrary,
}
#[derive(ComponentValue)]
#[component_value(name = "agent.acp_module.inputs", version = 1)]
struct Inputs {}
impl Loaded {
    /// 默认分发于可执行程序邻接目录；显式环境路径仅来自可信宿主。
    pub async fn open(app: &Application) -> Result<Self> {
        let path = match std::env::var_os("MAGUMU_ACP_MODULE") {
            Some(path) => std::path::PathBuf::from(path),
            None => std::env::current_exe()?.with_file_name(format!("{}magumu_acp_module{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)),
        };
        // SAFETY: 本机受信分发模块，通过稳定 C ABI 隔离执行。
        let library = unsafe { NativeLibrary::open_isolated(&path, None).await }.map_err(foreign)?;
        let native = library.clone();
        let service = app.provide(library.contract().clone(), move |owner, executor| {
            let native = native.clone();
            Box::pin(async move { native.object_async(&executor, owner).await })
        }).await.map_err(foreign)?;
        let root = library.contract().interface.key();
        let prepare = app.scope_root("acp-prepare", vec![root.clone()]).await.map_err(foreign)?;
        let prepared = app.prepare_component_module(prepare.require(&root).await.map_err(foreign)?, prepare.context(), Inputs {}.into_value().map_err(foreign)?).await.map_err(foreign)?;
        prepare.close().await.map_err(foreign)?;
        let component = app.install_prepared(prepared).await.map_err(foreign)?;
        let scope = app.scope_root("acp-connection", vec!["agent.acp/v1".into()]).await.map_err(foreign)?;
        let client = AcpClient::new(scope.require("agent.acp/v1").await.map_err(foreign)?, scope.context()).map_err(foreign)?;
        Ok(Self {client, scope, component, service, library})
    }
    /// 使用本连接作用域发布限域字节端点。
    pub fn transport(&self, endpoint: std::rc::Rc<crate::endpoint::Endpoint>) -> Result<ServiceRef<magumu_acp_protocol::Transport>> {
        let context: composition_compat::portable::CallContext = self.scope.context().into();
        ServiceRef::new(context.publish(std::rc::Rc::new(magumu_acp_protocol::Transport(std::rc::Rc::new(endpoint)))).map_err(foreign)?).map_err(foreign)
    }
    /// 关闭所有调用与代码租约后才能物理卸载。
    pub async fn close(self) -> Result<()> {
        let Self { client, scope, component, service, library } = self;
        drop(client);
        scope.close().await.map_err(foreign)?;
        component.retire().await.map_err(foreign)?;
        service.retire().await.map_err(foreign)?;
        library.drain().await.map_err(foreign)?;
        library.try_close().map_err(|_| Error::Protocol("ACP模块仍持代码租约".into()))?;
        Ok(())
    }
}
fn foreign(error: impl std::fmt::Display) -> Error { Error::Protocol(error.to_string()) }

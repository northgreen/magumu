//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use composition_compat::component_interface;

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 只读目录和受管元数据登记接口；登记不会装配或调用模型
pub const INTERFACE: &str = "agent.model_directory/v1";
/// 当前可发现模型及其真实提供者代次
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "agent.model_directory.entry", version = 1)]
pub struct Entry {
    /// 正式登记的公开模型别名
    pub alias: String,
    /// 当前服务fiber身份
    pub fiber: String,
    /// 当前服务epoch
    pub epoch: u64,
}

/// 宿主提供的ModelDirectory真实操作。
pub trait ModelDirectoryBackend {
    /// 委托受管操作 snapshot。
    fn snapshot(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Vec<Entry>>>;
}
/// 只持有后端委托的ModelDirectory公开合同。
pub struct ModelDirectory {
    backend: Rc<dyn ModelDirectoryBackend>,
}
impl ModelDirectory {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ModelDirectoryBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "model_directory",
    version = 1
)]
impl ModelDirectory {
    /// 经真实后端执行 snapshot。
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<Entry>> {
        self.backend.snapshot().await
    }
}
/// 宿主提供的ModelDirectoryControl真实操作。
pub trait ModelDirectoryControlBackend {
    /// 委托受管操作 remove。
    fn remove(&self, alias: String) -> composition_compat::Result<()>;
    /// 委托受管操作 declare。
    fn declare(&self, alias: String) -> composition_compat::Result<()>;
}
/// 只持有后端委托的ModelDirectoryControl公开合同。
pub struct ModelDirectoryControl {
    backend: Rc<dyn ModelDirectoryControlBackend>,
}
impl ModelDirectoryControl {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ModelDirectoryControlBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "model_directory_control",
    version = 2
)]
impl ModelDirectoryControl {
    /// 经真实后端执行 remove。
    pub fn remove(&self, alias: String) -> composition_compat::Result<()> {
        self.backend.remove(alias)
    }
    /// 经真实后端执行 declare。
    pub fn declare(&self, alias: String) -> composition_compat::Result<()> {
        self.backend.declare(alias)
    }
}

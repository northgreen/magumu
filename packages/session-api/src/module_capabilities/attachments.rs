//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::component_interface;

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 宿主提供的Attachments真实操作。
pub trait AttachmentsBackend {
    /// 委托受管操作 read。
    fn read(
        &self,
        image: ImageRef,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<Result<composition_compat::Bytes>>,
    >;
    /// 委托受管操作 import。
    fn import(
        &self,
        bytes: Vec<u8>,
        source: String,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<ImageRef>>>;
}
/// 只持有后端委托的Attachments公开合同。
pub struct Attachments {
    backend: Rc<dyn AttachmentsBackend>,
}
impl Attachments {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn AttachmentsBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_attachments",
    version = 2,
    portable
)]
impl Attachments {
    /// 经真实后端执行 read。
    pub async fn read(
        &self,
        image: ImageRef,
    ) -> composition_compat::Result<Result<composition_compat::Bytes>> {
        self.backend.read(image).await
    }
    /// 经真实后端执行 import。
    pub async fn import(
        &self,
        bytes: Vec<u8>,
        source: String,
    ) -> composition_compat::Result<Result<ImageRef>> {
        self.backend.import(bytes, source).await
    }
}

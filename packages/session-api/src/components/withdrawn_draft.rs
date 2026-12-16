//! 可信宿主用于恢复单条已撤回输入的受管合同。
use crate::{Id, ImageRef, Result};
use composition_compat::{ComponentValue, GuestContext, component_interface};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 仅供可信宿主显式绑定的撤回草稿查询接口。
pub const INTERFACE: &str = "app.withdrawn_draft_query/v1";

/// 恢复草稿所需的原始输入内容。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "app.withdrawn_draft", version = 1)]
pub struct WithdrawnDraft {
    /// 原输入所属 Agent。
    pub agent: Id,
    /// 原输入正文。
    pub text: String,
    /// 按原输入顺序保留的图片引用。
    pub images: Vec<ImageRef>,
}

/// 受管查询的宿主后端。
pub trait WithdrawnDraftBackend {
    /// 读取指定撤回记录，保留调用权限和业务错误。
    fn read(
        &self,
        caller: GuestContext,
        id: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<WithdrawnDraft>>>;
}

/// 从原 Coordinator 代次读取已撤回草稿的只读接口。
pub struct WithdrawnDraftQuery {
    backend: Rc<dyn WithdrawnDraftBackend>,
}

impl WithdrawnDraftQuery {
    /// 绑定原 Coordinator 所持有的后端。
    pub fn new(backend: Rc<dyn WithdrawnDraftBackend>) -> Self {
        Self { backend }
    }
}

#[component_interface(
    namespace = "app",
    name = "withdrawn_draft_query",
    version = 1
)]
impl WithdrawnDraftQuery {
    /// 查询撤回回执对应的 Agent、正文和图片。
    pub async fn read(
        &self,
        caller: GuestContext,
        id: Id,
    ) -> composition_compat::Result<Result<WithdrawnDraft>> {
        self.backend.read(caller, id).await
    }
}

//! 工厂调用Scope持有LSP回收责任，回执使用宿主签发的清理上下文。
use composition_compat::{
    component_interface,
    portable::{CallContext, CallEffect},
};
use std::rc::Rc;

type Runtime = super::super::lsp::Runtime;

struct LspCleanup(Rc<Runtime>);

#[component_interface(
    namespace = "tools",
    name = "lsp_cleanup_registration",
    version = 1,
    portable
)]
impl LspCleanup {
    /// 回执随原调用受理，观察者丢弃仍由core排空资源。
    pub fn register(&self) -> composition_compat::Result<CallEffect<()>> {
        let runtime = self.0.clone();
        Ok(CallEffect::new(
            (),
            Box::new(move |ctx| Box::pin(finish(runtime, ctx))),
        ))
    }
}

async fn finish(
    runtime: Rc<Runtime>,
    ctx: CallContext,
) -> composition_compat::Result<()> {
    runtime.close(ctx).await?.map_err(|_| {
        composition_compat::Error::InvalidOperation("LSP核销未确认".into())
    })
}

pub(super) async fn register(
    ctx: &CallContext,
    runtime: Rc<Runtime>,
) -> composition_compat::Result<()> {
    let object = ctx.publish(Rc::new(LspCleanup(runtime)))?;
    LspCleanupClient::new(object, ctx.clone())?.register().await
}

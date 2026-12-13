//! 模块生命周期内的动态工具注册容器；短命管理请求关闭后注册仍存活。
use super::tools::{Ticket, ToolCallback, ToolRegistry};
use crate::{Registration, Result, Tools};
use composition_compat::{
    component_interface,
    portable::{CallContext, CallEffect, ServiceRef},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

type Registrations = BTreeMap<String, Rc<RefCell<Option<Registration>>>>;
struct State {
    entries: RefCell<Registrations>,
    closed: Cell<bool>,
    tools: Tools,
}
/// 在组件 initialize 时取得；只有显式 close 或父组件清理才关闭全部注册。
pub struct ToolSession(Rc<State>);
#[component_interface(
    namespace = "agent",
    name = "module_tool_session",
    version = 1,
    portable
)]
impl ToolSession {
    /// 后续管理调用只消费同一 session 能力，不扩大宿主目录授权。
    pub async fn register(
        &self,
        context: CallContext,
        spec: crate::ToolSpec,
        callback: ServiceRef<ToolCallback>,
    ) -> composition_compat::Result<Result<Ticket>> {
        if self.0.closed.get() {
            return Err(composition_compat::Error::Closed);
        }
        let name = spec.name.clone();
        let registration = match self.0.tools.register(
            spec,
            super::tools::RemoteTool::new(context.clone(), callback),
        ) {
            Ok(registration) => registration,
            Err(error) => return Ok(Err(error)),
        };
        let registration = Rc::new(RefCell::new(Some(registration)));
        self.0
            .entries
            .borrow_mut()
            .insert(name.clone(), registration.clone());
        let registry = ToolRegistry::new(self.0.tools.clone());
        let ticket =
            registry.ticket(context, &name, registration.clone()).await;
        if ticket.is_err() || self.0.closed.get() {
            self.0.entries.borrow_mut().remove(&name);
            registration.borrow_mut().take();
        }
        if self.0.closed.get() {
            return Ok(Err(crate::Error::Cancelled));
        }
        Ok(ticket)
    }
    /// 撤销全部精确注册代次，已接收工具仍经原服务排空。
    pub async fn close(&self) -> composition_compat::Result<Result<()>> {
        Ok(close(self.0.clone()).await)
    }
}

pub(super) fn open(
    context: CallContext,
    tools: Tools,
) -> composition_compat::Result<CallEffect<ServiceRef<ToolSession>>> {
    let state = Rc::new(State {
        entries: RefCell::new(BTreeMap::new()),
        closed: Cell::new(false),
        tools,
    });
    let session = context.publish(Rc::new(ToolSession(state.clone())))?;
    let value = ServiceRef::new(session)?;
    Ok(CallEffect::new(
        value,
        Box::new(move |_| {
            Box::pin(async move {
                close(state).await.map_err(|error| {
                    composition_compat::Error::InvalidOperation(
                        error.to_string(),
                    )
                })
            })
        }),
    ))
}
async fn close(state: Rc<State>) -> Result<()> {
    state.closed.set(true);
    let entries = std::mem::take(&mut *state.entries.borrow_mut());
    for registration in entries.into_values() {
        registration.borrow_mut().take();
    }
    state.tools.reap_retired().await
}

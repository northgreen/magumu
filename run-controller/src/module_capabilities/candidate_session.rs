//! 候选组的组件级容器；每个服务器持有自己的宿主作用域与版本回执。
use crate::{
    Application, Result,
    capability::{Definition, service},
};
use composition_compat::{
    component_interface,
    portable::{CallContext, CallEffect, ServiceRef},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

struct State {
    application: Application,
    groups: RefCell<BTreeMap<String, composition_host::Scope>>,
    closed: Cell<bool>,
    operation: futures_util::lock::Mutex<()>,
}
/// 只管理自身候选组，没有批准、角色修改或宿主目录发现权。
pub struct CandidateSession(Rc<State>);
#[component_interface(
    namespace = "agent",
    name = "module_candidate_session",
    version = 1,
    portable
)]
impl CandidateSession {
    /// 同名候选沿原宿主 scope 更新，旧批准按原目录规则失效。
    pub async fn register(
        &self,
        definition: Definition,
    ) -> composition_compat::Result<Result<u64>> {
        let _operation = self.0.operation.lock().await;
        if self.0.closed.get() {
            return Err(composition_compat::Error::Closed);
        }
        let name = definition.name.clone();
        let existing = self.0.groups.borrow().get(&name).cloned();
        let scope = match existing {
            Some(scope) => scope,
            None => {
                self.0
                    .application
                    .scope("module-candidate", vec![service::INTERFACE.into()])
                    .await?
            }
        };
        // 先保存 scope，即使登记部分失败也由显式撤销或父回执收尾。
        self.0.groups.borrow_mut().insert(name, scope.clone());
        let object = scope.require(service::INTERFACE).await?;
        let client =
            service::CapabilityServiceClient::new(object, scope.context())?;
        client.register(definition).await
    }
    /// 只撤销本容器登记的精确候选，其他模块的同名新候选保持原所有权。
    pub async fn revoke(&self, name: String) -> composition_compat::Result<()> {
        let _operation = self.0.operation.lock().await;
        let scope = self.0.groups.borrow_mut().remove(&name);
        if let Some(scope) = scope {
            scope.close().await?;
        }
        Ok(())
    }
    /// 显式关闭全部组并等待原 core 回执完成。
    pub async fn close(&self) -> composition_compat::Result<()> {
        close(self.0.clone()).await
    }
}
pub(super) fn open(
    context: CallContext,
    application: Application,
) -> composition_compat::Result<CallEffect<ServiceRef<CandidateSession>>> {
    let state = Rc::new(State {
        application,
        groups: RefCell::new(BTreeMap::new()),
        closed: Cell::new(false),
        operation: futures_util::lock::Mutex::new(()),
    });
    let session = context.publish(Rc::new(CandidateSession(state.clone())))?;
    Ok(CallEffect::new(
        ServiceRef::new(session)?,
        Box::new(move |_| Box::pin(close(state))),
    ))
}
async fn close(state: Rc<State>) -> composition_compat::Result<()> {
    state.closed.set(true);
    let _operation = state.operation.lock().await;
    let groups = std::mem::take(&mut *state.groups.borrow_mut());
    let mut failure = None;
    for scope in groups.into_values() {
        if let Err(error) = scope.close().await {
            failure.get_or_insert(error);
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

//! 模块审计容器；每个真实请求持有独立 core 回执并及时归还准入配额。
use crate::network_audit::{
    self, Direction, Failure, NetworkAuditClient, Outcome, Progress, Start,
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
type Request = (composition_host::Scope, NetworkAuditClient);
struct State {
    application: crate::Application,
    scope: composition_host::Scope,
    client: NetworkAuditClient,
    requests: RefCell<BTreeMap<u64, Request>>,
    closed: Cell<bool>,
    operation: futures_util::lock::Mutex<()>,
}
/// 只拥有本模块审计作用域，策略、存储和准入仍在唯一 network.audit。
pub struct AuditSession(Rc<State>);
#[component_interface(
    namespace = "agent",
    name = "module_audit_session",
    version = 1,
    portable
)]
impl AuditSession {
    /// 每次请求取得独立持久回执；短命管理请求结束后仍在途。
    pub async fn begin(
        &self,
        start: Start,
    ) -> composition_compat::Result<Result<u64, Failure>> {
        let _operation = self.0.operation.lock().await;
        self.check()?;
        let scope = self
            .0
            .application
            .scope(
                "module.audit.request",
                vec![network_audit::INTERFACE.into()],
            )
            .await?;
        let client = NetworkAuditClient::new(
            scope.require(network_audit::INTERFACE).await?,
            scope.context(),
        )?;
        match client.begin(start).await {
            Ok(Ok(id)) => {
                self.0.requests.borrow_mut().insert(id, (scope, client));
                Ok(Ok(id))
            }
            result => {
                scope.close().await?;
                result
            }
        }
    }
    /// 先保存真实终态，再关闭该请求 core 回执并归还准入配额。
    pub async fn finish(
        &self,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> composition_compat::Result<Result<(), Failure>> {
        let _operation = self.0.operation.lock().await;
        self.check()?;
        let request = self.0.requests.borrow_mut().remove(&id);
        let Some((scope, client)) = request else {
            return Err(composition_compat::Error::InvalidOperation(
                "审计请求未归本session".into(),
            ));
        };
        let result = client.finish(id, outcome, progress).await;
        scope.close().await?;
        result
    }
    /// 凭据只登记到原宿主脱敏器。
    pub async fn register_secret(
        &self,
        secret: String,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.check()?;
        self.0.client.register_secret(secret).await
    }
    /// 内容只投影到本session拥有的在途回执，原采集授权继续生效。
    pub async fn capture(
        &self,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> composition_compat::Result<Result<(), Failure>> {
        let _operation = self.0.operation.lock().await;
        self.check()?;
        let client = self
            .0
            .requests
            .borrow()
            .get(&id)
            .map(|(_, client)| client.clone())
            .ok_or_else(|| {
                composition_compat::Error::InvalidOperation(
                    "审计请求未归本session".into(),
                )
            })?;
        client.capture(id, direction, bytes).await
    }
    /// 关闭遗留回执并等待原 core 清理，将未完成请求保留为 Interrupted。
    pub async fn close(&self) -> composition_compat::Result<()> {
        close(self.0.clone()).await
    }
}
impl AuditSession {
    fn check(&self) -> composition_compat::Result<()> {
        if self.0.closed.get() {
            Err(composition_compat::Error::Closed)
        } else {
            Ok(())
        }
    }
}
pub(super) async fn open(
    context: CallContext,
    application: crate::Application,
) -> composition_compat::Result<CallEffect<ServiceRef<AuditSession>>> {
    let scope = application
        .scope("module.audit", vec![network_audit::INTERFACE.into()])
        .await?;
    let client = NetworkAuditClient::new(
        scope.require(network_audit::INTERFACE).await?,
        scope.context(),
    )?;
    let state = Rc::new(State {
        application,
        scope,
        client,
        requests: RefCell::new(BTreeMap::new()),
        closed: Cell::new(false),
        operation: futures_util::lock::Mutex::new(()),
    });
    let session = context.publish(Rc::new(AuditSession(state.clone())))?;
    Ok(CallEffect::new(
        ServiceRef::new(session)?,
        Box::new(move |_| Box::pin(close(state))),
    ))
}
async fn close(state: Rc<State>) -> composition_compat::Result<()> {
    state.closed.set(true);
    let _operation = state.operation.lock().await;
    let requests = std::mem::take(&mut *state.requests.borrow_mut());
    let mut failure = None;
    for (scope, _) in requests.into_values() {
        if let Err(error) = scope.close().await {
            failure.get_or_insert(error);
        }
    }
    if let Err(error) = state.scope.clone().close().await {
        failure.get_or_insert(error);
    }
    failure.map_or(Ok(()), Err)
}

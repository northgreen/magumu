//! 可信装配者显式选择组件执行位置，真实实现由目标域创建。
use crate::{Application, Service};
use composition_compat::{
    Contract, Effect, Error, GuestContext, LocalDispatcher, LocalExecutor,
    LocalFuture, Object, Result, Value, WorkerDomain,
};
use std::sync::Arc;

type DomainFactory = dyn Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Object>>
    + Send
    + Sync;

impl Application {
    /// 在属于本应用的固定工作域发布服务，依赖及发现仍归原core图。
    ///
    /// 工厂捕获必须可发送，真实对象可以持有Rc等线程亲和状态。
    /// 未配置域、异应用域或已关闭域会明确拒绝；依赖替换仍沿原激活流程。
    pub async fn provide_on<F>(
        &self,
        domain: &WorkerDomain,
        contract: Contract,
        dependencies: Vec<String>,
        factory: F,
    ) -> Result<Service>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Object>>
            + Send
            + Sync
            + 'static,
    {
        let domains = self.workers().ok_or(Error::Closed)?;
        if !domains.iter().any(|owned| owned.id() == domain.id()) {
            return Err(Error::InvalidDefinition(
                "服务执行域属于其他应用".into(),
            ));
        }
        let dispatcher = domain.dispatcher();
        let factory: Arc<DomainFactory> = Arc::new(factory);
        self.provide_with(contract, dependencies, move |owner, _| {
            Box::pin(activate_on(owner, dispatcher.clone(), factory.clone()))
        })
        .await
    }
}

async fn activate_on(
    owner: GuestContext,
    dispatcher: LocalDispatcher,
    factory: Arc<DomainFactory>,
) -> Result<Object> {
    let worker_owner = owner.clone();
    let value = owner
        .execute(dispatcher, move |executor| {
            Box::pin(create_on(worker_owner, executor, factory))
        })
        .await?;
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(Error::ValueType("工作域服务对象")),
    }
}

async fn create_on(
    owner: GuestContext,
    executor: LocalExecutor,
    factory: Arc<DomainFactory>,
) -> Result<Effect> {
    let object = factory(owner, executor).await?;
    Ok(Effect::read(Value::Object(object)))
}

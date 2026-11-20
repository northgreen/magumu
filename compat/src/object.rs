//! 对象代理只保存契约和可调用能力，真实对象留在所属 LocalExecutor
//!
//! owner约束代码代次，调用context决定资源记账身份，两者不能互相替代。
//! 克隆Object不会把实现迁往新提供者，也不会授予创建者的服务目录权限
use crate::{
    Contract, Effect, Endpoint, Error, GuestContext, LocalExecutor, LocalFuture, Result, Value,
};
use std::sync::Arc;

/// 绑定创建者代次的自描述对象能力；调用前后均按同一契约检查值
#[derive(Clone)]
pub struct Object {
    owner: composition_core::ActivationOwner,
    origin: composition_core::ActivationOwner,
    contract: Arc<Contract>,
    fingerprint: Arc<str>,
    endpoint: Endpoint,
}
impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Object")
            .field("owner", &self.owner.identity())
            .field("origin", &self.origin.identity())
            .field("contract", &self.contract)
            .field("identity", &self.identity())
            .finish()
    }
}
impl Object {
    /// 宿主可把代码租约作为消费者资源登记；不能用它授予新的服务解析权限
    pub async fn pin_owner(&self) -> Result<composition_core::CallLease> {
        Ok(self.owner.pin().await?)
    }
    /// 注册新的能力时拒绝已退役的外层代理；此租约不授予其服务目录
    pub async fn pin_live_owner(&self) -> Result<composition_core::CallLease> {
        Ok(self.owner.pin_live().await?)
    }
    /// 语言层可以增加业务代次保护，但不能改变能力最初由谁签发
    pub fn originates_from(
        &self,
        runtime: &composition_core::Runtime,
        owner: composition_core::BindingId,
    ) -> bool {
        self.origin.belongs_to(runtime) && self.origin.identity() == owner
    }
    pub(crate) fn inherit_origin(mut self, source: &Self) -> Self {
        self.origin = source.origin.clone();
        self
    }
    pub fn identity(&self) -> u64 {
        self.endpoint.identity()
    }
    /// 创建者身份仅用于核对对象归属，不授予其依赖目录或代次租约
    pub fn owner_identity(&self) -> composition_core::BindingId {
        self.owner.identity()
    }
    pub fn contract(&self) -> &Contract {
        &self.contract
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    /// 持有创建者代次租约，输入先校验；输出转换失败仍保留逆操作
    pub fn export<F>(
        executor: &LocalExecutor,
        owner: GuestContext,
        contract: Contract,
        handler: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, String, Vec<Value>) -> LocalFuture<Result<Effect>> + 'static,
    {
        Self::export_owner(executor, owner.core.owner(), contract, handler)
    }
    pub fn export_owner<F>(
        executor: &LocalExecutor,
        owner: composition_core::ActivationOwner,
        contract: Contract,
        handler: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, String, Vec<Value>) -> LocalFuture<Result<Effect>> + 'static,
    {
        let fingerprint: Arc<str> = contract.fingerprint()?.into();
        let object_owner = owner.clone();
        let contract = Arc::new(contract);
        let descriptor = contract.clone();
        let handler = std::rc::Rc::new(handler);
        let endpoint = executor.endpoint(move |context, value| {
            let owner = owner.clone();
            let descriptor = descriptor.clone();
            let handler = handler.clone();
            Box::pin(async move {
                // 自身的清理任务已经由内核监管；再次钉住busy的自身会被当成新调用拒绝
                let _lease = if context.core.is_cleanup() && context.identity() == owner.identity()
                {
                    None
                } else {
                    Some(owner.pin().await?)
                };
                let Value::Map(mut call) = value else {
                    return Err(Error::ValueType("object invocation"));
                };
                let Some(Value::String(method)) = call.remove("method") else {
                    return Err(Error::ValueType("method"));
                };
                let Some(Value::List(arguments)) = call.remove("arguments") else {
                    return Err(Error::ValueType("arguments"));
                };
                descriptor.check_arguments(&method, &arguments)?;
                let effect = handler(context, method.clone(), arguments).await?;
                // 输出类型错误只改变结果，不能丢掉已成功获取资源的逆操作
                let value = effect.value.and_then(|value| {
                    descriptor.check_output(&method, &value)?;
                    Ok(value)
                });
                Ok(Effect {
                    value,
                    undo: effect.undo,
                })
            })
        })?;
        Ok(Self {
            origin: object_owner.clone(),
            owner: object_owner,
            contract,
            fingerprint,
            endpoint,
        })
    }
    /// 所有调用均经 Context.effect，不能直接执行未记账的语言端点
    pub async fn invoke(
        &self,
        context: &GuestContext,
        method: &str,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        self.contract.check_arguments(method, &arguments)?;
        context
            .invoke(
                self.endpoint.clone(),
                Value::Map(std::collections::BTreeMap::from([
                    ("method".into(), Value::String(method.into())),
                    ("arguments".into(), Value::List(arguments)),
                ])),
            )
            .await
    }
}

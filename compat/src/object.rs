//! 对象代理只保存契约和可调用能力，真实对象留在所属 LocalExecutor
use crate::{
    Contract, Effect, Endpoint, Error, GuestContext, LocalExecutor, LocalFuture, Result, Value,
};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Object {
    contract: Arc<Contract>,
    fingerprint: Arc<str>,
    endpoint: Endpoint,
}
impl Object {
    pub fn identity(&self) -> u64 {
        self.endpoint.identity()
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
        let contract = Arc::new(contract);
        let descriptor = contract.clone();
        let handler = std::rc::Rc::new(handler);
        let endpoint = executor.endpoint(move |context, value| {
            let owner = owner.clone();
            let descriptor = descriptor.clone();
            let handler = handler.clone();
            Box::pin(async move {
                let _lease = owner.pin().await?;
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

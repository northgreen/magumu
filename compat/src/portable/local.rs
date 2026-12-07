//! 本地适配只复用GuestContext/LocalExecutor，代码owner不取实际caller
use super::*;
use crate::{
    ComponentValue, Effect, Error, GuestContext, LocalExecutor, LocalUndo,
    Object,
};

#[derive(Clone)]
struct LocalBackend {
    caller: GuestContext,
    owner: composition_core::ActivationOwner,
    executor: Option<LocalExecutor>,
}
impl CallContext {
    /// 本地导出时明确提供代码owner和执行器，不创建隐藏Runtime
    pub fn local(
        caller: GuestContext,
        owner: GuestContext,
        executor: LocalExecutor,
    ) -> Self {
        Self::local_owned(caller, owner.core_owner(), executor)
    }
    /// 显式代码代次桥；发布不把代码绑定到消费者
    pub fn local_owned(
        caller: GuestContext,
        owner: composition_core::ActivationOwner,
        executor: LocalExecutor,
    ) -> Self {
        Self::new(LocalBackend {
            caller,
            owner,
            executor: Some(executor),
        })
    }
    /// 消费者只需调用权；此上下文不具备发布新代码的执行器
    pub fn caller(caller: GuestContext) -> Self {
        Self::new(LocalBackend {
            owner: caller.core_owner(),
            caller,
            executor: None,
        })
    }
}
impl From<GuestContext> for CallContext {
    fn from(context: GuestContext) -> Self {
        Self::caller(context)
    }
}
impl CallEffect<Value> {
    /// 宿主将完整结果及回执交给内核；清理沿用原代码owner
    pub fn into_local(
        self,
        owner: composition_core::ActivationOwner,
        executor: LocalExecutor,
    ) -> Effect {
        let undo = self.undo.map(|undo| {
            Box::new(move |caller| {
                undo(CallContext::local_owned(caller, owner, executor))
            }) as LocalUndo
        });
        Effect {
            value: self.value,
            undo,
        }
    }
}
impl CallBackend for LocalBackend {
    fn invoke(
        &self,
        capability: Value,
        method: String,
        mut arguments: Vec<Value>,
    ) -> LocalFuture<Result<Value>> {
        let caller = self.caller.clone();
        Box::pin(async move {
            match capability {
                Value::Object(object) => {
                    object.invoke(&caller, &method, arguments).await
                }
                Value::Handle(endpoint)
                    if method == "$call" && arguments.len() == 1 =>
                {
                    caller.invoke(endpoint, arguments.remove(0)).await
                }
                _ => Err(Error::ValueType("local capability")),
            }
        })
    }
    fn publish(
        &self,
        contract: Contract,
        handler: CallHandler,
    ) -> Result<ServiceObject> {
        self.executor.as_ref().ok_or_else(|| {
            Error::InvalidOperation("调用上下文未授予代码发布权".into())
        })?;
        self.publish_descriptor(
            crate::ContractDescriptor::new(contract)?,
            handler,
        )
    }
    fn publish_descriptor(
        &self,
        descriptor: crate::ContractDescriptor,
        handler: CallHandler,
    ) -> Result<ServiceObject> {
        let executor = self.executor.clone().ok_or_else(|| {
            Error::InvalidOperation("调用上下文未授予代码发布权".into())
        })?;
        let local = executor.clone();
        let owner = self.owner.clone();
        Object::export_descriptor(
            &executor,
            owner.clone(),
            descriptor,
            move |caller, method, args| {
                let context = CallContext::local_owned(
                    caller,
                    owner.clone(),
                    local.clone(),
                );
                let (handler, owner, executor) =
                    (handler.clone(), owner.clone(), local.clone());
                Box::pin(async move {
                    let effect = handler(context, method, args)
                        .await
                        .unwrap_or_else(|error| CallEffect {
                            value: Err(error),
                            undo: None,
                        });
                    Ok(effect.into_local(owner, executor))
                })
            },
        )
        .map(ServiceObject::from)
    }
    fn callback(&self, handler: CallbackHandler) -> Result<Callback> {
        let executor = self.executor.clone().ok_or_else(|| {
            Error::InvalidOperation("调用上下文未授予代码发布权".into())
        })?;
        let (local, owner) = (executor.clone(), self.owner.clone());
        let endpoint = executor.endpoint(move |caller, value| {
            let context = CallContext::local_owned(
                caller.clone(),
                owner.clone(),
                local.clone(),
            );
            let (handler, owner, executor) =
                (handler.clone(), owner.clone(), local.clone());
            Box::pin(async move {
                let _lease = if caller.is_cleanup()
                    && caller.identity() == owner.identity()
                {
                    None
                } else {
                    Some(owner.pin().await?)
                };
                let effect =
                    handler(context, value).await.unwrap_or_else(|error| {
                        CallEffect {
                            value: Err(error),
                            undo: None,
                        }
                    });
                Ok(effect.into_local(owner, executor))
            })
        })?;
        Callback::from_value(Value::Handle(endpoint))
    }
    fn sleep(&self, milliseconds: u64) -> LocalFuture<Result<()>> {
        Box::pin(async move {
            if milliseconds > 86_400_000 {
                return Err(Error::InvalidOperation("计时超过24小时".into()));
            }
            tokio::time::sleep(std::time::Duration::from_millis(milliseconds))
                .await;
            Ok(())
        })
    }
}

//! 对象代理只保存契约和可调用能力，真实对象留在所属 LocalExecutor
//!
//! owner约束代码代次，调用context决定资源记账身份，两者不能互相替代。
//! 克隆Object不会把实现迁往新提供者，也不会授予创建者的服务目录权限
use crate::{
    Contract, Effect, Endpoint, Error, GuestContext, LocalExecutor,
    LocalFuture, Result, Value,
};
use std::sync::Arc;

/// 绑定创建者代次的自描述对象能力；调用前后均按同一契约检查值
#[derive(Clone)]
pub struct Object {
    inner: Arc<ObjectInner>,
}

/// 能力描述与签发者不可变共享，避免放大每一个普通Value的枚举槽位。
#[derive(Clone)]
struct ObjectInner {
    grants: Vec<crate::CapabilityGrant>,
    owner: composition_core::ActivationOwner,
    origin: composition_core::ActivationOwner,
    descriptor: crate::ContractDescriptor,
    endpoint: Endpoint,
}
impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Object")
            .field("owner", &self.inner.owner.identity())
            .field("origin", &self.inner.origin.identity())
            .field("contract", &self.inner.descriptor.contract())
            .field("identity", &self.identity())
            .finish()
    }
}
impl Object {
    /// 保留类型化撤权错误，供可信门面在建立新调用前恢复入口
    pub fn check_grants(&self) -> Result<()> {
        for grant in &self.inner.grants {
            grant.check()?;
        }
        Ok(())
    }
    /// 代理包装可改变endpoint身份，但不能改变原始签发者及Runtime
    pub fn shares_origin(&self, other: &Self) -> bool {
        self.inner.origin.same_owner(&other.inner.origin)
    }
    pub(crate) fn with_grants(
        mut self,
        grants: Vec<crate::CapabilityGrant>,
    ) -> Self {
        Arc::make_mut(&mut self.inner).grants.extend(grants);
        self
    }
    /// 宿主可把代码租约作为消费者资源登记；不能用它授予新的服务解析权限
    pub async fn pin_owner(&self) -> Result<composition_core::CallLease> {
        Ok(self.inner.owner.pin().await?)
    }
    /// 注册新的能力时拒绝已退役的外层代理；此租约不授予其服务目录
    pub async fn pin_live_owner(&self) -> Result<composition_core::CallLease> {
        Ok(self.inner.owner.pin_live().await?)
    }
    /// 语言层可以增加业务代次保护，但不能改变能力最初由谁签发
    pub fn originates_from(
        &self,
        runtime: &composition_core::Runtime,
        owner: composition_core::BindingId,
    ) -> bool {
        self.inner.origin.belongs_to(runtime)
            && self.inner.origin.identity() == owner
    }
    pub(crate) fn inherit_origin(mut self, source: &Self) -> Self {
        Arc::make_mut(&mut self.inner).origin = source.inner.origin.clone();
        self
    }
    /// 增加外层owner和保活资源，只能转发原对象，不能替换实现或伪造origin。
    /// 返回的嵌套能力同样保活；普通数据不经过重新编码。
    pub fn forward(
        &self,
        executor: &LocalExecutor,
        owner: GuestContext,
    ) -> Result<Self> {
        self.forward_guarded(executor, owner, (), false)
    }
    /// 原工厂及其派生能力持有同一保活资源，入口代理本身不延长业务owner。
    pub fn retain<T: Clone + 'static>(
        &self,
        executor: &LocalExecutor,
        owner: GuestContext,
        keepalive: T,
    ) -> Result<Self> {
        self.forward_guarded(executor, owner, keepalive, true)
    }
    fn forward_guarded<T: Clone + 'static>(
        &self,
        executor: &LocalExecutor,
        owner: GuestContext,
        keepalive: T,
        retain_outputs: bool,
    ) -> Result<Self> {
        let object = self.clone();
        let local = executor.clone();
        let binding = owner.clone();
        Self::export(
            executor,
            owner,
            self.contract().clone(),
            move |caller, method, args| {
                let (object, executor, owner, keepalive) = (
                    object.clone(),
                    local.clone(),
                    binding.clone(),
                    keepalive.clone(),
                );
                Box::pin(async move {
                    let value = match object
                        .invoke(&caller, &method, args)
                        .await
                    {
                        Ok(value) => value,
                        // 内层调用已由core接管回执；外层仅转交同一业务失败。
                        Err(error) => return Ok(Effect::failed(error, None)),
                    };
                    let value = if retain_outputs {
                        retain_value(&executor, owner, keepalive, value)
                    } else {
                        Ok(value)
                    };
                    Ok(match value {
                        Ok(value) => Effect::read(value),
                        Err(error) => Effect::failed(error, None),
                    })
                })
            },
        )
        .map(|object| object.inherit_origin(self))
    }
    /// 底层端点的进程内身份；包装会变化，不等于origin或权限令牌
    pub fn identity(&self) -> u64 {
        self.inner.endpoint.identity()
    }
    /// 创建者身份仅用于核对对象归属，不授予其依赖目录或代次租约
    pub fn owner_identity(&self) -> composition_core::BindingId {
        self.inner.owner.identity()
    }
    /// 借用已经校验冻结的完整描述
    pub fn contract(&self) -> &Contract {
        self.inner.descriptor.contract()
    }
    pub(crate) fn descriptor(&self) -> crate::ContractDescriptor {
        self.inner.descriptor.clone()
    }
    /// 冻结描述的规范指纹，不缓存对象或调用者权限
    pub fn fingerprint(&self) -> &str {
        self.inner.descriptor.fingerprint()
    }
    /// 持有创建者代次租约，输入先校验；输出转换失败仍保留逆操作
    pub fn export<F>(
        executor: &LocalExecutor,
        owner: GuestContext,
        contract: Contract,
        handler: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, String, Vec<Value>) -> LocalFuture<Result<Effect>>
            + 'static,
    {
        Self::export_owner(executor, owner.core.owner(), contract, handler)
            .map(|object| owner.interfaces().guard_object(object))
    }
    /// 以显式代码owner导出，不继承额外目录授权；描述非法时不登记端点
    pub fn export_owner<F>(
        executor: &LocalExecutor,
        owner: composition_core::ActivationOwner,
        contract: Contract,
        handler: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, String, Vec<Value>) -> LocalFuture<Result<Effect>>
            + 'static,
    {
        Self::export_descriptor(
            executor,
            owner,
            crate::ContractDescriptor::new(contract)?,
            handler,
        )
    }
    /// 描述可共享，owner与端点仍为本次导出独立创建，调用仍实时获取代码租约。
    pub fn export_descriptor<F>(
        executor: &LocalExecutor,
        owner: composition_core::ActivationOwner,
        descriptor: crate::ContractDescriptor,
        handler: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, String, Vec<Value>) -> LocalFuture<Result<Effect>>
            + 'static,
    {
        let object_owner = owner.clone();
        let dispatch_descriptor = descriptor.clone();
        let handler = std::rc::Rc::new(handler);
        let endpoint = executor.endpoint(move |context, value| {
            let owner = owner.clone();
            let descriptor = dispatch_descriptor.clone();
            let handler = handler.clone();
            Box::pin(dispatch_object(
                context, owner, descriptor, handler, value,
            ))
        })?;
        Ok(Self {
            inner: Arc::new(ObjectInner {
                grants: Vec::new(),
                origin: object_owner.clone(),
                owner: object_owner,
                descriptor,
                endpoint,
            }),
        })
    }
    /// 所有调用均经 Context.effect，不能直接执行未记账的语言端点
    pub async fn invoke(
        &self,
        context: &GuestContext,
        method: &str,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        if !context.is_cleanup() {
            for grant in &self.inner.grants {
                grant.check()?;
            }
        }
        self.inner.descriptor.check_arguments(method, &arguments)?;
        context
            .invoke(
                self.inner
                    .endpoint
                    .clone()
                    .with_grants(self.inner.grants.clone()),
                Value::Map(crate::ValueMap::from([
                    ("method".into(), Value::String(method.into())),
                    ("arguments".into(), Value::List(arguments)),
                ])),
            )
            .await
            .map(|value| value.with_grants(&self.inner.grants))
    }
}

/// 端点只装配捕获；租约、解包及输出校验在同一具名调用中保持清理责任。
async fn dispatch_object<F>(
    context: GuestContext,
    owner: composition_core::ActivationOwner,
    descriptor: crate::ContractDescriptor,
    handler: std::rc::Rc<F>,
    value: Value,
) -> Result<Effect>
where
    F: Fn(GuestContext, String, Vec<Value>) -> LocalFuture<Result<Effect>>
        + 'static,
{
    // 自身清理由内核监管；再次钉住busy的自身会被当成新调用拒绝。
    let _lease = if context.core.is_cleanup()
        && context.identity() == owner.identity()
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
    // 大型纯数据转换及校验同样共享LocalSet预算；每个受管分派边界
    // 交还调度权，避免连续就绪的Journal/Reader调用饿住快照请求。
    tokio::task::yield_now().await;
    let effect = handler(context, method.clone(), arguments).await?;
    tokio::task::yield_now().await;
    // 输出类型错误只改变结果，不能丢掉已成功获取资源的逆操作。
    let value = effect.value.and_then(|value| {
        descriptor.check_output(&method, &value)?;
        Ok(value)
    });
    Ok(Effect {
        value,
        undo: effect.undo,
    })
}

fn retain_value<T: Clone + 'static>(
    executor: &LocalExecutor,
    owner: GuestContext,
    keepalive: T,
    value: Value,
) -> Result<Value> {
    Ok(match value {
        Value::Object(object) => {
            Value::Object(object.retain(executor, owner, keepalive)?)
        }
        Value::Handle(endpoint) => {
            let local = executor.clone();
            Value::Handle(executor.endpoint(move |caller, input| {
                let (executor, owner, keepalive, endpoint) = (
                    local.clone(),
                    owner.clone(),
                    keepalive.clone(),
                    endpoint.clone(),
                );
                Box::pin(async move {
                    let _lease = if caller.core.is_cleanup()
                        && caller.identity() == owner.identity()
                    {
                        None
                    } else {
                        Some(owner.pin_installed().await?)
                    };
                    let value = caller.invoke(endpoint, input).await?;
                    Ok(Effect::read(retain_value(
                        &executor, owner, keepalive, value,
                    )?))
                })
            })?)
        }
        Value::List(values) => Value::List(
            values
                .into_iter()
                .map(|v| {
                    retain_value(executor, owner.clone(), keepalive.clone(), v)
                })
                .collect::<Result<_>>()?,
        ),
        Value::Map(values) => Value::Map(
            values
                .into_iter()
                .map(|(k, v)| {
                    Ok((
                        k,
                        retain_value(
                            executor,
                            owner.clone(),
                            keepalive.clone(),
                            v,
                        )?,
                    ))
                })
                .collect::<Result<_>>()?,
        ),
        Value::Record { type_name, fields } => Value::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| {
                    Ok((
                        k,
                        retain_value(
                            executor,
                            owner.clone(),
                            keepalive.clone(),
                            v,
                        )?,
                    ))
                })
                .collect::<Result<_>>()?,
        },
        Value::Variant {
            type_name,
            case,
            value,
        } => Value::Variant {
            type_name,
            case,
            value: Box::new(retain_value(executor, owner, keepalive, *value)?),
        },
        value => value,
    })
}

//! 语言运行时的开放契约；工厂与业务实例分开归属，不依赖提供者重激活
use crate::*;
mod types;
pub use types::*;
#[cfg(test)]
mod contract_tests {
    use super::*;
    #[test]
    fn generated_backend_and_factory_keep_the_existing_sdk_contracts() {
        let factory_id = InterfaceId {
            namespace: "composition".into(),
            name: "language_factory".into(),
            major: 2,
        };
        let factory = factory_contract();
        let backend = contract("lua", 2);
        factory.validate().unwrap();
        backend.validate().unwrap();
        assert_eq!(factory.interface, factory_id.clone());
        assert_eq!(
            backend.methods["prepare"].output,
            Shape::Object(factory_id)
        );
        assert!(matches!(backend.methods["describe"].output, Shape::Ref(_)));
        assert!(matches!(
            backend.methods["prepare"].arguments[0],
            Shape::Ref(_)
        ));
        assert!(matches!(
            factory.methods["instantiate"].arguments[0],
            Shape::Ref(_)
        ));
    }
}
/// 语言发现协议的类型化转接器；外部运行时仍可通过稳定ABI提供相同协议
pub struct BackendInterface {
    delegate: BackendInterfaceClient,
}
#[component_interface(
    namespace = "composition",
    name = "backend_template",
    version = 2
)]
impl BackendInterface {
    /// 用真实caller转发自述请求；不复用代码owner的调用权限
    pub async fn describe(&self, caller: GuestContext) -> Result<Description> {
        self.delegate.in_context(caller).describe().await
    }
    /// 转发结构化编译请求，返回绑定原工厂代次的类型化对象
    pub async fn prepare(
        &self,
        caller: GuestContext,
        input: Prepare,
    ) -> Result<ObjectRef<FactoryInterface>> {
        self.delegate.in_context(caller).prepare(input).await
    }
}
impl BackendInterface {
    /// 用指定动态身份核对对象完整指纹，失败返回ContractMismatch
    pub fn from_object(
        object: Object,
        context: GuestContext,
        identity: InterfaceId,
    ) -> Result<Self> {
        Ok(Self {
            delegate: BackendInterfaceClient::new_at(
                object, context, identity,
            )?,
        })
    }
}
/// 工厂实例化显式委托内核能力；激活结果保留通用对象/Continue边界
pub struct FactoryInterface {
    delegate: FactoryInterfaceClient,
}
#[component_interface(
    namespace = "composition",
    name = "language_factory",
    version = 2
)]
impl FactoryInterface {
    /// 将显式Kernel及独立inputs交给工厂；返回值可保留Continue能力
    pub async fn instantiate(
        &self,
        caller: GuestContext,
        input: Instantiate,
    ) -> Result<Value> {
        self.delegate.in_context(caller).instantiate(input).await
    }
}
impl FactoryInterface {
    /// 按固定工厂协议核对对象指纹并绑定caller记账上下文
    pub fn from_object(object: Object, context: GuestContext) -> Result<Self> {
        Ok(Self {
            delegate: FactoryInterfaceClient::new(object, context)?,
        })
    }
}
/// 将任意后端名按UTF-8字节编码为稳定根身份，避免名称转义歧义
pub fn identity(name: &str, version: u32) -> InterfaceId {
    InterfaceId {
        namespace: "composition".into(),
        name: format!(
            "backend_{}",
            name.as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ),
        major: version,
    }
}
/// 以动态后端身份生成完整describe/prepare契约；不会加载后端
pub fn contract(name: &str, version: u32) -> Contract {
    BackendInterface::contract_at(identity(name, version))
}
/// 生成v2工厂instantiate契约，参数包括Kernel和独立实例输入
pub fn factory_contract() -> Contract {
    FactoryInterface::contract()
}
/// 把语言生成的能力绑定到业务激活，避免运行时代次长期存活使旧业务句柄仍可调用
pub fn bind_value(
    executor: &LocalExecutor,
    owner: GuestContext,
    value: Value,
) -> Result<Value> {
    Ok(match value {
        Value::Object(object) => {
            let original = object.clone();
            let ex = executor.clone();
            let binding = owner.clone();
            Value::Object(
                Object::export(
                    executor,
                    owner,
                    object.contract().clone(),
                    move |caller, method, args| {
                        let object = object.clone();
                        let ex = ex.clone();
                        let binding = binding.clone();
                        Box::pin(async move {
                            // 旧业务树可能仍在排空逆操作；普通旧句柄必须立即
                            // 拒绝，内核监管的清理继续使用原已安装代码。
                            let _live = if caller.is_cleanup() {
                                None
                            } else {
                                Some(binding.core_owner().pin_live().await?)
                            };
                            let args = args
                                .into_iter()
                                .map(|v| bind_value(&ex, binding.clone(), v))
                                .collect::<Result<_>>()?;
                            let value = object
                                .invoke(&caller, &method, args)
                                .await
                                .and_then(|value| {
                                    bind_value(&ex, binding, value)
                                });
                            // 内层调用已登记回执；外层代理只转交结果和原错误分类
                            Ok(Effect { value, undo: None })
                        })
                    },
                )?
                .inherit_origin(&original),
            )
        }
        Value::Handle(endpoint) => {
            let ex = executor.clone();
            Value::Handle(executor.endpoint(move |caller, input| {
                let endpoint = endpoint.clone();
                let ex = ex.clone();
                let owner = owner.clone();
                Box::pin(async move {
                    let _lease = if !caller.is_cleanup() {
                        Some(owner.core_owner().pin_live().await?)
                    } else if caller.identity() == owner.identity() {
                        None
                    } else {
                        Some(owner.pin_installed().await?)
                    };
                    let value = caller
                        .invoke(
                            endpoint,
                            bind_value(&ex, owner.clone(), input)?,
                        )
                        .await
                        .and_then(|value| bind_value(&ex, owner, value));
                    Ok(Effect { value, undo: None })
                })
            })?)
        }
        Value::List(values) => Value::List(
            values
                .into_iter()
                .map(|v| bind_value(executor, owner.clone(), v))
                .collect::<Result<_>>()?,
        ),
        Value::Map(values) => Value::Map(
            values
                .into_iter()
                .map(|(k, v)| Ok((k, bind_value(executor, owner.clone(), v)?)))
                .collect::<Result<_>>()?,
        ),
        Value::Record { type_name, fields } => Value::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, bind_value(executor, owner.clone(), v)?)))
                .collect::<Result<_>>()?,
        },
        Value::Variant {
            type_name,
            case,
            value,
        } => Value::Variant {
            type_name,
            case,
            value: Box::new(bind_value(executor, owner, *value)?),
        },
        other => other,
    })
}

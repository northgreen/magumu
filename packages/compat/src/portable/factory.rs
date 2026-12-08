//! 工厂协议单独版本化，ABI函数表仍为v2；读取描述不构造业务实例
use super::{
    CallContext, CallEffect, PortableBinding, ServiceObject, ServiceRef,
    assembly::{PortableAssembly, PreparedComponent},
};
use crate::{
    ComponentValue, Contract, Error, Result, Value, component_interface,
};
use std::{collections::BTreeMap, rc::Rc};

/// 通用模块根，只保存输入转换与prepare函数，不运行initialize
pub struct ComponentModule {
    prepare: Rc<dyn Fn(Value) -> Result<PreparedComponent>>,
    schema: Contract,
}
impl ComponentModule {
    /// 同一Component声明的薄入口；构造及describe均无业务激活
    pub fn new<T: PortableAssembly>() -> Self {
        let mut types = BTreeMap::new();
        let shape = T::Inputs::shape(&mut types);
        let schema = Contract {
            interface: crate::InterfaceId {
                namespace: "composition".into(),
                name: "component_inputs".into(),
                major: 1,
            },
            types,
            methods: BTreeMap::from([(
                "inputs".into(),
                crate::Method {
                    arguments: vec![shape],
                    output: crate::Shape::Null,
                },
            )]),
        };
        Self {
            schema,
            prepare: Rc::new(|value| {
                T::prepare_portable(T::Inputs::from_value(value)?)
            }),
        }
    }
}
#[component_interface(
    namespace = "composition",
    name = "component_module",
    version = 2,
    portable
)]
impl ComponentModule {
    /// 读取完整输入形状；不计算动态依赖身份、不执行初始化
    pub fn describe(&self) -> Result<Contract> {
        Ok(self.schema.clone())
    }
    /// 求值一次依赖身份，发布冻结工厂；仍不构造业务实例
    pub fn prepare(
        &self,
        context: CallContext,
        inputs: Value,
    ) -> Result<ServiceRef<ComponentFactory>> {
        self.schema
            .check_arguments("inputs", std::slice::from_ref(&inputs))?;
        let prepared = (self.prepare)(inputs)?;
        ServiceRef::new(
            context.publish(Rc::new(ComponentFactory { prepared }))?,
        )
    }
}
/// 冻结声明与激活入口；多接口和子组件都来自同一PreparedComponent
pub struct ComponentFactory {
    prepared: PreparedComponent,
}
impl ComponentFactory {
    /// 本地装配也可以发布同一工厂协议，消费者不需要知道部署形式
    pub fn new(prepared: PreparedComponent) -> Self {
        Self { prepared }
    }
}
#[component_interface(
    namespace = "composition",
    name = "component_factory",
    version = 2,
    portable
)]
impl ComponentFactory {
    /// 返回同一冻结描述，不在每次读取时重算依赖身份
    pub fn describe(&self) -> Result<crate::assembly::AssemblyDefinition> {
        Ok(self.prepared.definition().clone())
    }
    /// 子工厂只描述准备结果，挂载与所有权仍由宿主管理
    pub fn children(
        &self,
        context: CallContext,
    ) -> Result<Vec<ServiceRef<ComponentFactory>>> {
        self.prepared
            .children()
            .iter()
            .cloned()
            .map(|prepared| {
                ServiceRef::new(context.publish(Rc::new(Self { prepared }))?)
            })
            .collect()
    }
    /// 激活时只接受已声明、精确指纹匹配的依赖，初始化回执不可丢弃
    pub async fn activate(
        &self,
        context: CallContext,
        dependencies: Vec<Option<Value>>,
    ) -> Result<CallEffect<Value>> {
        let dependencies = dependencies
            .into_iter()
            .map(|value| value.map(ServiceObject::from_value).transpose())
            .collect::<Result<Vec<_>>>()?;
        self.prepared.activate(context, dependencies).await
    }
}
/// 工厂客户端按默认版本核对，不允许把普通对象伪装成装配工厂
pub fn factory_client(
    object: ServiceObject,
    context: CallContext,
) -> Result<ComponentFactoryClient> {
    ComponentFactoryClient::bind_shared(
        object,
        context,
        <ComponentFactoryClient as PortableBinding>::interface_id(),
    )
    .map_err(|_| Error::ContractMismatch("component factory/v2".into()))
}

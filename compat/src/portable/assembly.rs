//! 可部署装配的唯一准备描述；工厂只在宿主激活时构造业务状态
use super::{CallContext, CallEffect, ServiceObject};
use crate::{
    ComponentValue, Contract, Error, LocalFuture, Presence, Requirement,
    Result, Shape, Value,
};
use std::{collections::BTreeMap, rc::Rc};

/// 显式opt-in的组件，不允许把宿主私有Inputs当作跨库配置
///
/// 裸资源不能作为可部署输入：
/// ```compile_fail
/// use composition_compat::{Component, Result, component_interface};
/// #[derive(Component)]
/// #[component(portable)]
/// struct Invalid { #[input] file: std::fs::File }
/// #[component_interface(
///     namespace="demo", name="invalid", version=1, portable
/// )]
/// impl Invalid { pub fn ready(&self) -> Result<bool> { Ok(true) } }
/// ```
/// 宿主私有调用上下文和逆操作不伪装为可移植签名：
/// ```compile_fail
/// use composition_compat::{GuestContext, Result, component_interface};
/// struct Invalid;
/// #[component_interface(
///     namespace="demo", name="invalid", version=1, portable
/// )]
/// impl Invalid {
///     pub fn run(&self, caller: GuestContext) -> Result<bool> { Ok(true) }
/// }
/// ```
/// ```compile_fail
/// use composition_compat::{TypedEffect, Result, component_interface};
/// struct Invalid;
/// #[component_interface(
///     namespace="demo", name="invalid", version=1, portable
/// )]
/// impl Invalid {
///     pub fn run(&self) -> Result<TypedEffect<bool>> {
///         Ok(TypedEffect::read(true))
///     }
/// }
/// ```
/// 已知能力不能使用本地端点签名越过中立边界：
/// ```compile_fail
/// use composition_compat::{Endpoint, Result, component_interface};
/// struct Invalid;
/// #[component_interface(
///     namespace="demo", name="invalid", version=1, portable
/// )]
/// impl Invalid {
///     pub fn run(&self, callback: Endpoint) -> Result<bool> { Ok(true) }
/// }
/// ```
pub trait PortableAssembly: Sized + 'static {
    /// 同一输入结构用于本地和模块准备；prepare会拒绝能力和裸资源
    type Inputs: ComponentValue + Clone + 'static;
    /// 身份表达式只在这里求值一次，激活不再重新计算
    fn prepare_portable(inputs: Self::Inputs) -> Result<PreparedComponent>;
}
type Factory = dyn Fn(
    CallContext,
    Vec<Option<ServiceObject>>,
) -> LocalFuture<Result<CallEffect<Value>>>;
/// 冻结输入、契约与依赖的完整工厂；不含激活后的业务实例
#[derive(Clone)]
pub struct PreparedComponent {
    /// 与现有跨语言子图共用的结构化描述
    definition: crate::assembly::AssemblyDefinition,
    /// 准备时检查过的实例数据，不夹带授予能力
    inputs: Value,
    /// 子组件仍由宿主所有权图激活和清理
    children: Vec<PreparedComponent>,
    factory: Rc<Factory>,
}
impl PreparedComponent {
    /// 借用冻结的完整声明，不能在准备后替换依赖或导出
    pub fn definition(&self) -> &crate::assembly::AssemblyDefinition {
        &self.definition
    }
    /// 借用已验证的实例数据，不含授予能力
    pub fn inputs(&self) -> &Value {
        &self.inputs
    }
    /// 借用同一冻结子图，子节点由宿主挂载
    pub fn children(&self) -> &[Self] {
        &self.children
    }
    /// 冻结同源声明，拒绝能力输入、重复提供者和不完整契约
    pub fn new<I: ComponentValue>(
        inputs: I,
        provides: Vec<Contract>,
        requires: Vec<Requirement<Contract>>,
        children: Vec<Self>,
        factory: impl Fn(
            CallContext,
            Vec<Option<ServiceObject>>,
        ) -> LocalFuture<Result<CallEffect<Value>>>
        + 'static,
    ) -> Result<Self> {
        let mut types = BTreeMap::new();
        let input = I::shape(&mut types);
        let inputs = inputs.into_value()?;
        check_data(&inputs, 0)?;
        let definition = crate::assembly::AssemblyDefinition {
            name: std::any::type_name::<I>().into(),
            factory: crate::assembly::AssemblyFactory {
                backend: "rust-component".into(),
                version: 1,
                source: String::new(),
                backend_options: crate::Data::Map(BTreeMap::new()),
                limits: crate::language::Limits::default(),
            },
            input,
            types,
            requires: crate::requirement::merge_contracts(requires)?,
            provides,
            children: children
                .iter()
                .map(|child| crate::assembly::AssemblyInstance {
                    definition: Box::new(child.definition.clone()),
                    inputs: child.inputs.clone(),
                })
                .collect(),
        };
        if definition.provides.is_empty() {
            return Err(Error::InvalidDefinition("装配必须提供接口".into()));
        }
        definition.validate(&inputs)?;
        Ok(Self {
            definition,
            inputs,
            children,
            factory: Rc::new(factory),
        })
    }
    /// 只接受声明中的能力，完整指纹逐项核对，不能靠排列或名称扩大授予
    pub async fn activate(
        &self,
        context: CallContext,
        dependencies: Vec<Option<ServiceObject>>,
    ) -> Result<CallEffect<Value>> {
        if dependencies.len() != self.definition.requires.len() {
            return Err(Error::InvalidDefinition("授予依赖数目不匹配".into()));
        }
        for (object, requirement) in
            dependencies.iter().zip(&self.definition.requires)
        {
            let contract = &requirement.target;
            let Some(object) = object else {
                if requirement.presence == Presence::Required {
                    return Err(Error::InvalidDefinition(format!(
                        "必需依赖缺席：{}",
                        contract.interface.key()
                    )));
                }
                continue;
            };
            if object.contract().fingerprint()? != contract.fingerprint()? {
                return Err(Error::ContractMismatch(contract.interface.key()));
            }
        }
        let effect = (self.factory)(context, dependencies).await?;
        // 输出验证只替换value，始终留下初始化和清理的回执
        Ok(effect.map(|value| check_exports(value, &self.definition.provides)))
    }
}
/// 工厂导出必须与声明精确一致；多接口共享实例由生成初始化实现保证
pub fn check_exports(value: Value, contracts: &[Contract]) -> Result<Value> {
    let Value::List(values) = &value else {
        return Err(Error::ValueType("component exports"));
    };
    if values.len() != contracts.len() {
        return Err(Error::InvalidContract("导出接口数目不匹配".into()));
    }
    let mut actual = BTreeMap::new();
    for value in values {
        let object = ServiceObject::from_value(value.clone())?;
        if actual
            .insert(
                object.contract().interface.key(),
                object.contract().fingerprint()?,
            )
            .is_some()
        {
            return Err(Error::Duplicate(object.contract().interface.key()));
        }
    }
    for contract in contracts {
        if actual.get(&contract.interface.key())
            != Some(&contract.fingerprint()?)
        {
            return Err(Error::ContractMismatch(contract.interface.key()));
        }
    }
    Ok(value)
}
fn check_data(value: &Value, depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(Error::InvalidDefinition("输入超过64层".into()));
    }
    match value {
        Value::Handle(_) | Value::Object(_) | Value::Transport(_) => {
            return Err(Error::InvalidDefinition(
                "组件输入不能夹带能力".into(),
            ));
        }
        Value::List(values) => {
            for value in values {
                check_data(value, depth + 1)?;
            }
        }
        Value::Map(fields) | Value::Record { fields, .. } => {
            for value in fields.values() {
                check_data(value, depth + 1)?;
            }
        }
        Value::Variant { value, .. } => check_data(value, depth + 1)?,
        _ => {}
    }
    Ok(())
}
/// 按冻结身份查找依赖，多个字段可绑定同一个被去重的能力
pub fn dependency<T: super::PortableBinding>(
    dependencies: &[Option<ServiceObject>],
    context: CallContext,
    contract: &Contract,
) -> Result<T> {
    let object = dependencies
        .iter()
        .flatten()
        .find(|object| object.contract().interface == contract.interface)
        .ok_or_else(|| Error::UnknownInterface(contract.interface.key()))?;
    T::bind_shared(object.clone(), context, contract.interface.clone())
}
/// 已通过槽位与指纹校验的依赖中，缺席槽位映射为 None。
pub fn optional_dependency<T: super::PortableBinding>(
    dependencies: &[Option<ServiceObject>],
    context: CallContext,
    contract: &Contract,
) -> Result<Option<T>> {
    dependencies
        .iter()
        .flatten()
        .find(|object| object.contract().interface == contract.interface)
        .map(|object| {
            T::bind_shared(object.clone(), context, contract.interface.clone())
        })
        .transpose()
}
/// 常用输入形状辅助；公开以供编译失败测试确认资源没有隐式数据形状
pub fn input_shape<T: ComponentValue>() -> Shape {
    T::shape(&mut BTreeMap::new())
}

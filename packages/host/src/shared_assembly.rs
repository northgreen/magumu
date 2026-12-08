//! 同源Rust装配与完整模块工厂的宿主适配，始终使用Application原目录和core树
use crate::{Application, ComponentAssembly, PreparedAssembly};
use composition_compat::{
    Effect, Error, GuestContext, LocalExecutor, LocalFuture, Object, Presence,
    Result, Value,
    assembly::AssemblyDefinition,
    portable::{
        CallContext, ServiceObject,
        assembly::{PortableAssembly, PreparedComponent},
        factory::{
            ComponentFactoryClient, ComponentModuleClient, factory_client,
        },
    },
};

impl<T: PortableAssembly> ComponentAssembly for T {
    type Inputs = T::Inputs;
    fn prepare(inputs: Self::Inputs) -> Result<PreparedAssembly> {
        prepare_local(T::prepare_portable(inputs)?)
    }
}
fn prepare_local(prepared: PreparedComponent) -> Result<PreparedAssembly> {
    let children = prepared
        .children()
        .iter()
        .cloned()
        .map(prepare_local)
        .collect::<Result<Vec<_>>>()?;
    let contracts = prepared.definition().provides.clone();
    let dependencies = prepared.definition().requires.clone();
    Ok(PreparedAssembly::effects(
        contracts,
        dependencies,
        move |owner, executor| {
            Box::pin(activate_local(prepared.clone(), owner, executor))
        },
    )?
    .with_children(children))
}

/// 按声明解析依赖，激活回执仍记入真实业务owner。
async fn activate_local(
    prepared: PreparedComponent,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<Effect> {
    let dependencies =
        resolve_dependencies(&owner, prepared.definition()).await?;
    let context =
        CallContext::local(owner.clone(), owner.clone(), executor.clone());
    let effect = prepared.activate(context, dependencies).await?;
    Ok(effect.into_local(owner.core_owner(), executor))
}
async fn resolve_dependencies(
    owner: &GuestContext,
    definition: &AssemblyDefinition,
) -> Result<Vec<Option<ServiceObject>>> {
    let mut objects = Vec::new();
    for dependency in &definition.requires {
        let contract = &dependency.target;
        let object = match dependency.presence {
            Presence::Required => {
                Some(owner.require_object(&contract.interface.key()).await?)
            }
            Presence::Optional => {
                owner
                    .require_optional_object(&contract.interface.key())
                    .await?
            }
        };
        if let Some(object) = &object
            && object.fingerprint() != contract.fingerprint()?
        {
            return Err(Error::ContractMismatch(contract.interface.key()));
        }
        objects.push(object.map(ServiceObject::from));
    }
    Ok(objects)
}
impl Application {
    /// 准备完整模块工厂；object来自现有NativeLibrary/Loader的受管代码代次
    ///
    /// 只读取schema、冻结声明和子工厂，不初始化业务。inputs必须为声明中的数据，
    /// 激活依赖由当前组件真实GuestContext逐项解析，不给模块全目录访问权
    pub async fn prepare_component_module(
        &self,
        object: Object,
        caller: GuestContext,
        inputs: Value,
    ) -> Result<PreparedAssembly> {
        self.prepare_component_module_checked(object, caller, inputs, None)
            .await
    }

    /// 清单装配在冻结工厂之前核对整树输入形状、依赖、导出及子节点。
    ///
    /// expected不授予能力；每次激活仍只从真实owner解析已声明的依赖。
    pub async fn prepare_component_module_checked(
        &self,
        object: Object,
        caller: GuestContext,
        inputs: Value,
        expected: Option<&AssemblyDefinition>,
    ) -> Result<PreparedAssembly> {
        if !caller.belongs_to(&self.runtime()) {
            return Err(Error::InvalidDefinition(
                "工厂调用者属于其他Runtime".into(),
            ));
        }
        let module = ComponentModuleClient::new(object, caller.clone())?;
        let schema = module.describe().await?;
        schema.check_arguments("inputs", std::slice::from_ref(&inputs))?;
        let factory = module.prepare(inputs.clone()).await?;
        let client = factory_client(factory.object, caller.clone().into())?;
        let definition = client.describe().await?;
        definition.validate(&inputs)?;
        if let Some(expected) = expected {
            expected.validate(&inputs)?;
            check_child(&definition, expected)?;
        }
        prepare_remote(client, caller, definition).await
    }
}
fn prepare_remote(
    factory: ComponentFactoryClient,
    caller: GuestContext,
    definition: AssemblyDefinition,
) -> LocalFuture<Result<PreparedAssembly>> {
    Box::pin(async move {
        let children = factory.children().await?;
        if children.len() != definition.children.len() {
            return Err(Error::InvalidDefinition(
                "子工厂与完整声明不一致".into(),
            ));
        }
        let mut prepared_children = Vec::new();
        for (child, expected) in children.into_iter().zip(&definition.children)
        {
            let client = factory_client(child.object, caller.clone().into())?;
            let actual = client.describe().await?;
            actual.validate(&expected.inputs)?;
            check_child(&actual, &expected.definition)?;
            prepared_children
                .push(prepare_remote(client, caller.clone(), actual).await?);
        }
        let provides = definition.provides.clone();
        let requires = definition.requires.clone();
        Ok(PreparedAssembly::effects(
            provides,
            requires,
            move |owner, executor| {
                Box::pin(activate_remote(
                    factory.clone(),
                    definition.clone(),
                    owner,
                    executor,
                ))
            },
        )?
        .with_children(prepared_children))
    })
}

/// 先调用冻结工厂，再将输出绑定到真实业务代次；代码租约不变。
async fn activate_remote(
    factory: ComponentFactoryClient,
    definition: AssemblyDefinition,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<Effect> {
    let dependencies = resolve_dependencies(&owner, &definition).await?;
    let args = dependencies
        .into_iter()
        .map(|object| object.map(ServiceObject::into_value))
        .collect();
    let output = factory.in_context(owner.clone()).activate(args).await?;
    let output =
        composition_compat::language::bind_value(&executor, owner, output)?;
    Ok(Effect::read(output))
}
fn check_child(
    actual: &AssemblyDefinition,
    expected: &AssemblyDefinition,
) -> Result<()> {
    let actual_factory = serde_json::to_value(&actual.factory)
        .map_err(|error| Error::InvalidDefinition(error.to_string()))?;
    let expected_factory = serde_json::to_value(&expected.factory)
        .map_err(|error| Error::InvalidDefinition(error.to_string()))?;
    if actual.input != expected.input
        || actual_factory != expected_factory
        || actual.types != expected.types
        || actual.children.len() != expected.children.len()
        || actual.requires.len() != expected.requires.len()
        || actual.provides.len() != expected.provides.len()
    {
        return Err(Error::InvalidDefinition("子工厂形状与声明不匹配".into()));
    }
    for (a, b) in actual.requires.iter().zip(&expected.requires) {
        if a.presence != b.presence {
            return Err(Error::InvalidDefinition(
                "子工厂依赖presence与声明不匹配".into(),
            ));
        }
        if a.target.fingerprint()? != b.target.fingerprint()? {
            return Err(Error::ContractMismatch(b.target.interface.key()));
        }
    }
    for (a, b) in actual.provides.iter().zip(&expected.provides) {
        if a.fingerprint()? != b.fingerprint()? {
            return Err(Error::ContractMismatch(b.interface.key()));
        }
    }
    // 校验完整冻结后缀，不能让每个子工厂重置16层/256节点预算
    for (actual, expected) in actual.children.iter().zip(&expected.children) {
        if !same_data(&actual.inputs, &expected.inputs) {
            return Err(Error::InvalidDefinition(
                "子工厂输入与清单不匹配".into(),
            ));
        }
        check_child(&actual.definition, &expected.definition)?;
    }
    Ok(())
}

/// 纯数据结构比较保留Record/Variant名义身份，不接受能力或隐式数值转换。
fn same_data(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Integer(a), Value::Integer(b)) => a == b,
        (Value::Unsigned(a), Value::Unsigned(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Bytes(a), Value::Bytes(b)) => a == b,
        (Value::List(a), Value::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_data(a, b))
        }
        (Value::Map(a), Value::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same_data(a, b)))
        }
        (
            Value::Record {
                type_name: a_name,
                fields: a,
            },
            Value::Record {
                type_name: b_name,
                fields: b,
            },
        ) => {
            a_name == b_name
                && a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same_data(a, b)))
        }
        (
            Value::Variant {
                type_name: a_name,
                case: a_case,
                value: a,
            },
            Value::Variant {
                type_name: b_name,
                case: b_case,
                value: b,
            },
        ) => a_name == b_name && a_case == b_case && same_data(a, b),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{
        Data, Shape,
        assembly::{AssemblyFactory, AssemblyInstance},
    };
    use std::collections::BTreeMap;

    fn definition(children: Vec<AssemblyInstance>) -> AssemblyDefinition {
        AssemblyDefinition {
            name: "frozen".into(),
            factory: AssemblyFactory {
                backend: "rust-component".into(),
                version: 1,
                source: String::new(),
                backend_options: Data::Map(BTreeMap::new()),
                limits: composition_compat::language::Limits::default(),
            },
            input: Shape::Null,
            types: BTreeMap::new(),
            requires: Vec::new(),
            provides: Vec::new(),
            children,
        }
    }
    fn child(definition: AssemblyDefinition) -> AssemblyInstance {
        AssemblyInstance {
            definition: Box::new(definition),
            inputs: Value::Null,
        }
    }
    #[test]
    fn a_child_factory_cannot_replace_the_frozen_descendant_tree() {
        let expected = definition(vec![child(definition(Vec::new()))]);
        let actual = definition(vec![child(expected.clone())]);
        expected.validate(&Value::Null).unwrap();
        actual.validate(&Value::Null).unwrap();
        assert!(matches!(
            check_child(&actual, &expected),
            Err(Error::InvalidDefinition(_))
        ));
        check_child(&expected, &expected).unwrap();
    }

    #[test]
    fn declared_child_inputs_and_factory_selection_are_frozen() {
        let expected = definition(vec![child(definition(Vec::new()))]);
        let mut changed = expected.clone();
        changed.children[0].inputs = Value::String("changed".into());
        assert!(matches!(
            check_child(&changed, &expected),
            Err(Error::InvalidDefinition(_))
        ));
        let mut changed = expected.clone();
        changed.children[0].definition.factory.backend = "lua".into();
        assert!(matches!(
            check_child(&changed, &expected),
            Err(Error::InvalidDefinition(_))
        ));
    }

    #[test]
    fn dependency_presence_is_part_of_the_frozen_child_tree() {
        let mut contract = definition(Vec::new());
        let target =
            composition_compat::Dependency::<ComponentModuleClient>::new()
                .unwrap()
                .contract()
                .clone();
        contract
            .requires
            .push(composition_compat::Requirement::optional(target));
        let expected = definition(vec![child(contract)]);
        let mut actual = expected.clone();
        actual.children[0].definition.requires[0].presence = Presence::Required;
        assert!(matches!(
            check_child(&actual, &expected),
            Err(Error::InvalidDefinition(_))
        ));
    }

    #[test]
    fn nominal_input_comparison_preserves_records_and_variant_identity() {
        let fields = std::collections::BTreeMap::from([(
            "value".into(),
            Value::String("input".into()),
        )]);
        let record = Value::Record {
            type_name: "inputs".into(),
            fields: fields.into(),
        };
        assert!(same_data(&record, &record));
        assert!(!same_data(&record, &Value::Map(Default::default())));
        let variant = Value::Variant {
            type_name: "choice".into(),
            case: "selected".into(),
            value: Box::new(record),
        };
        assert!(same_data(&variant, &variant));
        let Value::Variant {
            mut case,
            type_name,
            value,
        } = variant.clone()
        else {
            unreachable!()
        };
        case.push_str("_other");
        assert!(!same_data(
            &variant,
            &Value::Variant {
                type_name,
                case,
                value
            }
        ));
    }
}

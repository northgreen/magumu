//! 同源Rust装配与完整模块工厂的宿主适配，始终使用Application原目录和core树
use crate::{Application, ComponentAssembly, PreparedAssembly};
use composition_compat::{
    Effect, Error, GuestContext, LocalFuture, Object, Result, Value,
    assembly::AssemblyDefinition,
    portable::{
        CallContext, ServiceObject,
        assembly::{PortableAssembly, PreparedComponent},
        factory::{ComponentFactoryClient, ComponentModuleClient, factory_client},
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
    Ok(
        PreparedAssembly::effects(contracts, dependencies, move |owner, executor| {
            let prepared = prepared.clone();
            Box::pin(async move {
                let dependencies = resolve_dependencies(&owner, prepared.definition()).await?;
                let context = CallContext::local(owner.clone(), owner.clone(), executor.clone());
                let effect = prepared.activate(context, dependencies).await?;
                Ok(effect.into_local(owner.core_owner(), executor))
            })
        })?
        .with_children(children),
    )
}
async fn resolve_dependencies(
    owner: &GuestContext,
    definition: &AssemblyDefinition,
) -> Result<Vec<ServiceObject>> {
    let mut objects = Vec::new();
    for contract in &definition.requires {
        let object = owner.require_object(&contract.interface.key()).await?;
        if object.fingerprint() != contract.fingerprint()? {
            return Err(Error::ContractMismatch(contract.interface.key()));
        }
        objects.push(ServiceObject::from(object));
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
        if !caller.belongs_to(&self.runtime()) {
            return Err(Error::InvalidDefinition("工厂调用者属于其他Runtime".into()));
        }
        let module = ComponentModuleClient::new(object, caller.clone())?;
        let schema = module.describe().await?;
        schema.check_arguments("inputs", std::slice::from_ref(&inputs))?;
        let factory = module.prepare(inputs.clone()).await?;
        let client = factory_client(factory.object, caller.clone().into())?;
        let definition = client.describe().await?;
        definition.validate(&inputs)?;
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
            return Err(Error::InvalidDefinition("子工厂与完整声明不一致".into()));
        }
        let mut prepared_children = Vec::new();
        for (child, expected) in children.into_iter().zip(&definition.children) {
            let client = factory_client(child.object, caller.clone().into())?;
            let actual = client.describe().await?;
            actual.validate(&expected.inputs)?;
            check_child(&actual, &expected.definition)?;
            prepared_children.push(prepare_remote(client, caller.clone(), actual).await?);
        }
        let provides = definition.provides.clone();
        let requires = definition.requires.clone();
        Ok(
            PreparedAssembly::effects(provides, requires, move |owner, executor| {
                let (factory, definition) = (factory.clone(), definition.clone());
                Box::pin(async move {
                    let dependencies = resolve_dependencies(&owner, &definition).await?;
                    let args = dependencies
                        .into_iter()
                        .map(ServiceObject::into_value)
                        .collect();
                    let output = factory.in_context(owner.clone()).activate(args).await?;
                    // 代码租约仍由NativeLibrary持有；外层保护绑定真实业务代次
                    let output =
                        composition_compat::language::bind_value(&executor, owner, output)?;
                    Ok(Effect::read(output))
                })
            })?
            .with_children(prepared_children),
        )
    })
}
fn check_child(actual: &AssemblyDefinition, expected: &AssemblyDefinition) -> Result<()> {
    if actual.input != expected.input
        || actual.types != expected.types
        || actual.children.len() != expected.children.len()
        || actual.requires.len() != expected.requires.len()
        || actual.provides.len() != expected.provides.len()
    {
        return Err(Error::InvalidDefinition("子工厂形状与声明不匹配".into()));
    }
    for (a, b) in actual
        .requires
        .iter()
        .chain(&actual.provides)
        .zip(expected.requires.iter().chain(&expected.provides))
    {
        if a.fingerprint()? != b.fingerprint()? {
            return Err(Error::ContractMismatch(b.interface.key()));
        }
    }
    // 校验完整冻结后缀，不能让每个子工厂重置16层/256节点预算
    for (actual, expected) in actual.children.iter().zip(&expected.children) {
        check_child(&actual.definition, &expected.definition)?;
    }
    Ok(())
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
}

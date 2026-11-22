//! 可跨ABI的完整装配声明；输入、语言选项和服务能力是三个独立边界
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

/// 所有名称在prepare前已具体化；动态身份不能在激活时再次求值
#[derive(Clone, Debug, ComponentValue, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.definition", version = 1)]
pub struct AssemblyDefinition {
    pub name: String,
    pub factory: AssemblyFactory,
    pub input: Shape,
    pub types: BTreeMap<String, Shape>,
    pub requires: Vec<Contract>,
    pub provides: Vec<Contract>,
    pub children: Vec<AssemblyInstance>,
}

/// backend是开放身份，不使用业务target或语言枚举；options只包含后端配置数据
#[derive(Clone, Debug, ComponentValue, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.factory", version = 1)]
pub struct AssemblyFactory {
    pub backend: String,
    pub version: u32,
    pub source: String,
    #[serde(with = "data_json")]
    pub backend_options: Data,
    pub limits: language::Limits,
}

/// 子图的实例输入随定义冻结，所有权由真实core父子树管理
#[derive(Clone, Debug, ComponentValue, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.instance", version = 1)]
pub struct AssemblyInstance {
    pub definition: Box<AssemblyDefinition>,
    #[serde(with = "input_json")]
    pub inputs: Value,
}

impl AssemblyDefinition {
    pub fn validate(&self, inputs: &Value) -> Result<()> {
        let mut remaining = 256;
        self.validate_tree(inputs, 0, &mut remaining, &mut BTreeSet::new())
    }

    fn validate_tree(
        &self,
        inputs: &Value,
        depth: usize,
        remaining: &mut usize,
        provided: &mut BTreeSet<String>,
    ) -> Result<()> {
        if depth >= 16 || *remaining == 0 {
            return Err(Error::InvalidDefinition("装配图超过16层或256节点".into()));
        }
        *remaining -= 1;
        self.request().validate()?;
        if self.factory.backend.is_empty() || self.factory.version == 0 {
            return Err(Error::InvalidDefinition("装配后端身份无效".into()));
        }
        let schema = self.input_contract();
        schema.validate()?;
        schema.check_arguments("inputs", std::slice::from_ref(inputs))?;
        check_contracts(&self.requires)?;
        check_contracts(&self.provides)?;
        for contract in &self.provides {
            if !provided.insert(contract.interface.key()) {
                return Err(Error::Duplicate(contract.interface.key()));
            }
        }
        for child in &self.children {
            child
                .definition
                .validate_tree(&child.inputs, depth + 1, remaining, provided)?;
        }
        Ok(())
    }

    /// 复用Contract校验名义类型、未知字段、数值与深度，不另建输入验证器
    fn input_contract(&self) -> Contract {
        Contract {
            interface: InterfaceId {
                namespace: "composition".into(),
                name: "assembly_input".into(),
                major: 1,
            },
            types: self.types.clone(),
            methods: BTreeMap::from([(
                "inputs".into(),
                Method {
                    arguments: vec![self.input.clone()],
                    output: Shape::Null,
                },
            )]),
        }
    }

    pub fn request(&self) -> language::Prepare {
        language::Prepare {
            name: self.name.clone(),
            source: self.factory.source.clone(),
            options: self.factory.backend_options.clone(),
            limits: self.factory.limits.clone(),
        }
    }

    /// Rust derive和语言工厂最终都通过同一种Definition声明内核依赖与提供集合
    pub fn component_definition(&self) -> Definition {
        Definition {
            name: self.name.clone(),
            backend: self.factory.backend.clone(),
            source: String::new(),
            inject: self.requires.iter().map(|c| c.interface.key()).collect(),
            provide: self.provides.iter().map(|c| c.interface.key()).collect(),
        }
    }
}

fn check_contracts(contracts: &[Contract]) -> Result<()> {
    let mut names = BTreeSet::new();
    for contract in contracts {
        contract.validate()?;
        if !names.insert(contract.interface.key()) {
            return Err(Error::Duplicate(contract.interface.key()));
        }
    }
    Ok(())
}

/// 配置只接受纯数据，Object/Handle必须由宿主授权后注入，不能从JSON伪造
pub mod input_json {
    use super::*;
    use serde::{Deserialize, Serialize};

    pub fn serialize<S: serde::Serializer>(
        value: &Value,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        Data::from_value(value.clone())
            .and_then(Data::into_json)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Value, D::Error> {
        Data::from_json(serde_json::Value::deserialize(deserializer)?)
            .and_then(ComponentValue::into_value)
            .map_err(serde::de::Error::custom)
    }
}

mod data_json {
    use super::*;
    use serde::{Deserialize, Serialize};

    pub fn serialize<S: serde::Serializer>(
        value: &Data,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        value
            .clone()
            .into_json()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Data, D::Error> {
        Data::from_json(serde_json::Value::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)
    }
}

//! 可跨ABI的完整装配声明；输入、语言选项和服务能力是三个独立边界
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

/// 所有名称在prepare前已具体化；动态身份不能在激活时再次求值
#[derive(Clone, Debug, ComponentValue, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.definition", version = 1)]
pub struct AssemblyDefinition {
    /// 组件诊断名称
    pub name: String,
    /// 开放后端与编译请求，不含实例输入
    pub factory: AssemblyFactory,
    /// 本节点实例输入的根形状
    pub input: Shape,
    /// 输入引用的完整名义类型图
    pub types: BTreeMap<String, Shape>,
    /// 激活前必须满足的完整依赖契约
    pub requires: Vec<Contract>,
    /// 工厂必须精确返回的完整导出契约
    pub provides: Vec<Contract>,
    /// 固定的子装配及其独立输入
    pub children: Vec<AssemblyInstance>,
}

/// backend是开放身份，不使用业务target或语言枚举；options只包含后端配置数据
#[derive(Clone, Debug, ComponentValue, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.factory", version = 1)]
pub struct AssemblyFactory {
    /// 后端开放名称，不是语言枚举
    pub backend: String,
    /// 后端协议主版本，必须非零
    pub version: u32,
    /// 交给该后端编译的源码
    pub source: String,
    /// Map根纯数据配置，不能包含对象或实例能力
    #[serde(with = "data_json")]
    pub backend_options: Data,
    /// 后端必须明确支持的执行限制
    pub limits: language::Limits,
}

/// 子图的实例输入随定义冻结，所有权由真实core父子树管理
#[derive(Clone, Debug, ComponentValue, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.instance", version = 1)]
pub struct AssemblyInstance {
    /// 子节点的完整定义
    pub definition: Box<AssemblyDefinition>,
    /// 按子节点input校验的实例值；能力只允许宿主显式注入
    #[serde(with = "input_json")]
    pub inputs: Value,
}

impl AssemblyDefinition {
    /// 检查输入、契约、全树唯一提供者及16层/256节点预算，不执行任何工厂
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

    /// 生成独立编译请求，不将实例inputs混入backend_options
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

    /// 只序列化可表示为JSON的纯数据；能力和Bytes返回serde错误
    pub fn serialize<S: serde::Serializer>(
        value: &Value,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        Data::from_value(value.clone())
            .and_then(Data::into_json)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }

    /// 从JSON建立有界纯数据Value，不能由配置伪造Object或Handle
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

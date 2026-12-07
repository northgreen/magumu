//! 可跨ABI的完整装配声明；输入、语言选项和服务能力是三个独立边界
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

pub mod input_json;

/// 所有名称在prepare前已具体化；动态身份不能在激活时再次求值
#[derive(
    Clone,
    Debug,
    ComponentValue,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.definition", version = 2)]
pub struct AssemblyDefinition {
    /// 组件诊断名称
    pub name: String,
    /// 开放后端与编译请求，不含实例输入
    pub factory: AssemblyFactory,
    /// 本节点实例输入的根形状
    pub input: Shape,
    /// 输入引用的完整名义类型图
    pub types: BTreeMap<String, Shape>,
    /// 激活时冻结存在性的完整依赖契约。
    pub requires: Vec<Requirement<Contract>>,
    /// 工厂必须精确返回的完整导出契约
    pub provides: Vec<Contract>,
    /// 固定的子装配及其独立输入
    pub children: Vec<AssemblyInstance>,
}

/// backend是开放身份，不使用业务target或语言枚举；options只包含后端配置数据
#[derive(
    Clone,
    Debug,
    ComponentValue,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.factory", version = 1)]
pub struct AssemblyFactory {
    /// 后端开放名称，独立于语言枚举
    pub backend: String,
    /// 后端协议主版本，必须非零
    #[schemars(range(min = 1))]
    pub version: u32,
    /// 交给该后端编译的源码
    pub source: String,
    /// Map 根纯数据配置，不能包含对象或实例能力；实际字段由后端
    /// Description.options 的 OptionsSchema 经 Description::check 校验
    #[serde(with = "data_json")]
    #[schemars(with = "BTreeMap<String, serde_json::Value>")]
    pub backend_options: Data,
    /// 后端必须明确支持的执行限制
    pub limits: language::Limits,
}

/// 子图的实例输入随定义冻结，所有权由真实core父子树管理
#[derive(
    Clone,
    Debug,
    ComponentValue,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "composition.assembly.instance", version = 2)]
pub struct AssemblyInstance {
    /// 子节点的完整定义
    pub definition: Box<AssemblyDefinition>,
    /// 按子节点 definition.input/types 组成的 Contract 校验实例值；
    /// JSON 是 input_json 的纯数据或名义封装，能力只允许宿主显式注入
    #[serde(with = "input_json")]
    #[schemars(with = "serde_json::Value")]
    pub inputs: Value,
}

impl AssemblyDefinition {
    /// 合并相同依赖身份；完整指纹一致时优先采用必需声明。
    pub fn requirements(&self) -> Result<Vec<Requirement<Contract>>> {
        crate::requirement::merge_contracts(self.requires.clone())
    }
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
            return Err(Error::InvalidDefinition(
                "装配图超过16层或256节点".into(),
            ));
        }
        *remaining -= 1;
        self.request().validate()?;
        if self.factory.backend.is_empty() || self.factory.version == 0 {
            return Err(Error::InvalidDefinition("装配后端身份无效".into()));
        }
        let schema = self.input_contract();
        schema.validate()?;
        schema.check_arguments("inputs", std::slice::from_ref(inputs))?;
        self.requirements()?;
        check_contracts(&self.provides)?;
        for contract in &self.provides {
            if !provided.insert(contract.interface.key()) {
                return Err(Error::Duplicate(contract.interface.key()));
            }
        }
        for child in &self.children {
            child.definition.validate_tree(
                &child.inputs,
                depth + 1,
                remaining,
                provided,
            )?;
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
            inject: self
                .requires
                .iter()
                .cloned()
                .map(|r| r.map(|c| c.interface.key()))
                .collect(),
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

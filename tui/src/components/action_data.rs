//! 动作固定字段与开放参数Schema分离，开放参数不能携带调用能力
use super::{
    action_registry::{Descriptor, Invocation},
    data_tree::DataTree,
    shape_data::ShapeData,
};
use composition_compat::{ComponentValue, Result, Shape, Value};
use std::collections::BTreeMap;

#[derive(ComponentValue)]
#[component_value(name = "ui.action.descriptor", version = 3)]
struct DescriptorData {
    id: String,
    name: String,
    scope: String,
    description: String,
    version: u32,
    parameters: ShapeData,
    types: BTreeMap<String, ShapeData>,
}
impl ComponentValue for Descriptor {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        DescriptorData::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        DescriptorData {
            id: self.id,
            name: self.name,
            scope: self.scope,
            description: self.description,
            version: self.version,
            parameters: self.parameters.into(),
            types: self.types.into_iter().map(|(k, v)| (k, v.into())).collect(),
        }
        .into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        let value = DescriptorData::from_value(value)?;
        Ok(Self {
            id: value.id,
            name: value.name,
            scope: value.scope,
            description: value.description,
            version: value.version,
            parameters: value.parameters.into(),
            types: value
                .types
                .into_iter()
                .map(|(k, v)| (k, v.into()))
                .collect(),
        })
    }
}
#[derive(ComponentValue)]
#[component_value(name = "ui.action.invocation", version = 2)]
struct InvocationData {
    node: Option<super::scene_actions::NodeEvent>,
    action: String,
    version: u32,
    arguments: DataTree,
    window: Option<u64>,
    buffer: Option<u64>,
    agent: Option<u64>,
}
impl ComponentValue for Invocation {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        InvocationData::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        InvocationData {
            node: self.node,
            action: self.action,
            version: self.version,
            arguments: DataTree(self.arguments),
            window: self.window,
            buffer: self.buffer,
            agent: self.agent,
        }
        .into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        let value = InvocationData::from_value(value)?;
        Ok(Self {
            node: value.node,
            action: value.action,
            version: value.version,
            arguments: value.arguments.0,
            window: value.window,
            buffer: value.buffer,
            agent: value.agent,
        })
    }
}

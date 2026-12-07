//! 用户配置中的开放参数保留严格数据树；固定键位字段直接进入名义Record
use super::config::{Binding, When};
use crate::components::data_tree::DataTree;
use composition_compat::{ComponentValue, Result, Shape, Value};
use std::collections::BTreeMap;

#[derive(ComponentValue)]
#[component_value(name = "ui.keymap.binding", version = 2)]
struct BindingData {
    when: When,
    origin: String,
    version: u32,
    keys: Vec<String>,
    action: Option<String>,
    args: DataTree,
    hydra: Option<String>,
    mode: Option<String>,
    consume: bool,
    unbind: bool,
    hint: String,
    after: Option<String>,
}
impl ComponentValue for Binding {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        BindingData::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        BindingData {
            when: self.when,
            origin: self.origin,
            version: self.version,
            keys: self.keys,
            action: self.action,
            args: DataTree(self.args),
            hydra: self.hydra,
            mode: self.mode,
            consume: self.consume,
            unbind: self.unbind,
            hint: self.hint,
            after: self.after,
        }
        .into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        let value = BindingData::from_value(value)?;
        Ok(Self {
            when: value.when,
            origin: value.origin,
            version: value.version,
            keys: value.keys,
            action: value.action,
            args: value.args.0,
            hydra: value.hydra,
            mode: value.mode,
            consume: value.consume,
            unbind: value.unbind,
            hint: value.hint,
            after: value.after,
        })
    }
}

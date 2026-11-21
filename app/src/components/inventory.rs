//! 管理列表的稳定值契约；不包含展示文本或内核私有表示
use composition_compat::ComponentValue;

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_inventory", version = 1)]
pub struct Inventory {
    pub modules: Vec<Module>,
    pub retained_code: Vec<RetainedCode>,
}

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_module", version = 1)]
pub struct Module {
    pub name: String,
    pub interface: String,
    /// 内核仅公开不透明身份；消费者不得解析为地址或可复用槽号
    pub id: String,
    pub state: ModuleState,
    /// 已移出内核快照的模块没有当前 epoch
    pub epoch: Option<u64>,
    pub native_instances: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_retained_code", version = 1)]
pub struct RetainedCode {
    pub name: String,
    pub native_instances: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_state", version = 1)]
pub enum ModuleState {
    Inactive,
    Loading,
    Active,
    Unloading,
    Failed,
    Faulted,
    Removed,
}

impl From<composition_core::FiberState> for ModuleState {
    fn from(state: composition_core::FiberState) -> Self {
        use composition_core::FiberState;
        match state {
            FiberState::Inactive => Self::Inactive,
            FiberState::Loading => Self::Loading,
            FiberState::Active => Self::Active,
            FiberState::Unloading => Self::Unloading,
            FiberState::Failed => Self::Failed,
            FiberState::Faulted => Self::Faulted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::Value;

    #[test]
    fn inventory_roundtrips_all_states_and_preserves_optional_epoch() {
        let states = [
            ModuleState::Inactive,
            ModuleState::Loading,
            ModuleState::Active,
            ModuleState::Unloading,
            ModuleState::Failed,
            ModuleState::Faulted,
            ModuleState::Removed,
        ];
        for state in states {
            let inventory = Inventory {
                modules: vec![Module {
                    name: "module".into(),
                    interface: "test.module/v1".into(),
                    id: "opaque-id".into(),
                    state,
                    epoch: (state != ModuleState::Removed).then_some(u64::MAX),
                    native_instances: 4,
                }],
                retained_code: vec![RetainedCode {
                    name: "old-module".into(),
                    native_instances: 5,
                }],
            };
            let wire = inventory.clone().into_value().unwrap();
            assert!(matches!(wire, Value::Record { .. }));
            assert_eq!(Inventory::from_value(wire).unwrap(), inventory);
        }
        assert!(Inventory::from_value(Value::String("{}".into())).is_err());
    }
}

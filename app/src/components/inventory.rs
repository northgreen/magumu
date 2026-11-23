//! 管理列表的稳定值契约；不包含展示文本或内核私有表示
//!
//! 仅依赖兼容层值描述；生命周期由 core 快照投影，代码实例数由库租约提供
//! DTO 不持有 Object/Scope，传递清单不会扩大消费者能力
use composition_compat::ComponentValue;

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_inventory", version = 1)]
/// 管理器记录与存活代码租约的只读快照
pub struct Inventory {
    /// 当前仍在管理器记录中的模块
    pub modules: Vec<Module>,
    /// 已替换/退役但仍有原生实例持有的代码
    pub retained_code: Vec<RetainedCode>,
}

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_module", version = 1)]
/// 一个受管模块的内核状态投影；不赋予调用或管理能力
pub struct Module {
    /// 清单名称
    pub name: String,
    /// 主接口；整图 assembly 使用首个导出
    pub interface: String,
    /// 内核仅公开不透明身份；消费者不得解析为地址或可复用槽号
    pub id: String,
    /// 本次内核快照中的生命周期状态
    pub state: ModuleState,
    /// 已移出内核快照的模块没有当前 epoch
    pub epoch: Option<u64>,
    /// 该原生库当前存活实例数；非原生组件为零
    pub native_instances: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_retained_code", version = 1)]
/// 不再是当前受管实现，但尚不能安全卸载的原生映像
pub struct RetainedCode {
    /// 原清单名称
    pub name: String,
    /// 仍固定该代码映像的实例数量
    pub native_instances: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.component_state", version = 1)]
/// 内核生命周期的值协议；Removed 由管理器在身份不再存在时补充
pub enum ModuleState {
    /// 尚未激活或等待依赖
    Inactive,
    /// 正在激活
    Loading,
    /// 当前代次激活完成
    Active,
    /// 正在退役或回收
    Unloading,
    /// 激活失败
    Failed,
    /// 清理失败，内核仍保留故障资源记录
    Faulted,
    /// 内核快照中已无该身份，不能提供当前 epoch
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

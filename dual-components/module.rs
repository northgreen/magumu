//! Echo/Greeter 完整产品的 C ABI 薄入口；仅选择共享 crate 中的装配
#![deny(missing_docs)]

fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<
        composition_dual_components::Deployment,
    >()
}

composition_native::export_module!(module);

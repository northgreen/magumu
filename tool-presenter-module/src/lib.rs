//! 正式展示器薄入口；实现、接口和装配声明均来自同一个组件。
#![deny(missing_docs)]

/// 本地与 FFI 共用的完整着色展示器。
pub use presenter::ToolPresenter;
#[cfg(test)]
mod baseline_tests;
mod presenter;
#[cfg(test)]
mod protocol_tests;
pub mod wire;

fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<ToolPresenter>()
}
composition_native::export_module!(module);

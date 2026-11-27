//! 真实工具展示器的稳定 C ABI 薄入口；业务逻辑全部位于共享 crate
#![deny(missing_docs)]
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<magumu_tool_presenter::ToolPresenter>()
}
composition_native::export_module!(module);

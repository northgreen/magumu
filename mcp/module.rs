//! 官方 MCP 动态模块；Tokio reactor 和 LocalSet 归本动态库所有。
#![deny(missing_docs)]
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<magumu_mcp::external::Mcp>(
    )
}
composition_native::export_async_module!(module);

//! 官方 Git/JJ 模块薄入口；业务复用 VCS 分支的唯一提供者实现。
//!
//! 模块 I/O reactor 由既有 SDK 管理，组件图和权限仍归宿主。
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<
        magumu_vcs_provider::ProcessProvider,
    >()
}
composition_native::export_async_module!(module);

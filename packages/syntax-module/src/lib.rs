//! 官方语法语言模块薄入口， grammar 与查询只链接进此动态库。
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<
        magumu_syntax_engine::Syntax,
    >()
}
composition_native::export_module!(module);

//! 可选文档 Reader 的薄稳定 C ABI 入口。
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<
        magumu_document_formats::Formats,
    >()
}
composition_native::export_module!(module);

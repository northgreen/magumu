//! 官方展示器薄组件；工具投影复用唯一方法，语法实现留在外置库。
#![deny(missing_docs)]

/// 官方完整展示器，同源工厂只提供只读文档能力。
#[derive(Default, composition_compat::Component)]
#[component(portable, input_name = "ui.tool_presenter.inputs")]
pub struct ToolPresenter {
    #[state]
    highlighter: magumu_syntax_engine::Highlighter,
}
#[composition_compat::component_interface(
    namespace = "ui",
    name = "tool_presenter",
    version = 2,
    portable
)]
impl ToolPresenter {
    /// 复用原投影和有界计算线程，添加外置 grammar 的语义结果。
    pub async fn project(
        &self,
        request: magumu_tool_presenter::Request,
    ) -> composition_compat::Result<magumu_tool_presenter::document::Document> {
        let highlighter = self.highlighter.clone();
        magumu_tool_presenter::project_highlighted(request, move |source, name| {
            highlighter.code(source, name)
        })
        .await
    }
}
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<ToolPresenter>()
}
composition_native::export_module!(module);

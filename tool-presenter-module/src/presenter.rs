//! 正式 v2 外围组件：旧协议在此终结，语法引擎只接收中立展示请求。
use super::wire::Request;
use composition_compat::{Component, component_interface};
use magumu_syntax_engine::Highlighter;

/// 与原正式组件相同的工厂、接口及缓存生命周期。
#[derive(Default, Component)]
#[component(portable, input_name = "ui.tool_presenter.inputs")]
pub struct ToolPresenter {
    #[state]
    highlighter: Highlighter,
}

#[component_interface(
    namespace = "ui",
    name = "tool_presenter",
    version = 2,
    portable
)]
impl ToolPresenter {
    /// 在外围投影业务记录，然后执行受管只读展示计算。
    pub async fn project(
        &self,
        request: Request,
    ) -> composition_compat::Result<magumu_tool_presenter::document::Document>
    {
        let request = request.presentation().map_err(|error| {
            composition_compat::Error::InvalidOperation(error.to_string())
        })?;
        let highlighter = self.highlighter.clone();
        magumu_tool_presenter::project_highlighted(
            request,
            move |source, language| highlighter.code(source, language),
        )
        .await
    }
}

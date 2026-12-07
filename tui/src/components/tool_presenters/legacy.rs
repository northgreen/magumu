//! 本地文本后备与第三方旧 v2 展示器共用外围 wire 定义。
use super::Request;
use composition_compat::{Component, component_interface};

/// 本地旧协议组件，实际绘制委托中立呈现核心。
#[derive(Default, Component)]
#[component(portable, input_name = "ui.tool_presenter.inputs")]
pub struct ToolPresenter {
    #[state]
    presenter: magumu_tool_presenter::ToolPresenter,
}

#[component_interface(
    namespace = "ui",
    name = "tool_presenter",
    version = 2,
    portable
)]
impl ToolPresenter {
    /// 保留原 v2 合同，校验后显式投影业务历史。
    pub async fn project(
        &self,
        request: Request,
    ) -> composition_compat::Result<magumu_tool_presenter::document::Document>
    {
        let request = request.presentation().map_err(super::foreign)?;
        self.presenter.project(request).await
    }
}

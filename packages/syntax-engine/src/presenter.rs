//! 带语法能力的正式展示器；本地测试与薄动态库复用同一组件声明。
use crate::Highlighter;
use composition_compat::{Component, component_interface};

/// 正式只读工具展示器，着色缓存由实例拥有并随退役释放。
#[derive(Default, Component)]
#[component(portable, input_name = "ui.execution_presenter.inputs")]
pub struct ToolPresenter {
    #[state]
    highlighter: Highlighter,
}

#[component_interface(
    namespace = "ui",
    name = "execution_presenter",
    version = 1,
    portable
)]
impl ToolPresenter {
    /// 复用唯一投影，在有界计算线程生成语义组，不读取文件或执行工具。
    /// 无效请求仍返回原类型化错误；完成及取消均等待工作线程排空。
    pub async fn project(
        &self,
        request: magumu_tool_presenter::Request,
    ) -> composition_compat::Result<magumu_tool_presenter::document::Document>
    {
        let highlighter = self.highlighter.clone();
        magumu_tool_presenter::project_highlighted(
            request,
            move |source, language| highlighter.code(source, language),
        )
        .await
    }
}

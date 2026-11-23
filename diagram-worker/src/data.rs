//! 图表协议只携带拥有型数据和语义组，不携带颜色、HTML或终端命令
#[cfg(feature = "component")]
use composition_compat::ComponentValue;

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.options", version = 1)
)]
pub struct Options {
    pub max_columns: u32,
    pub max_rows: u32,
    pub max_cells: u32,
    pub timeout_ms: u32,
    /// 详情模式精确保留源码，供宿主动作切换，不重新调用布局后端
    pub source_detail: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            max_columns: 256,
            max_rows: 256,
            max_cells: 32_768,
            timeout_ms: 200,
            source_detail: false,
        }
    }
}
#[derive(Clone, Debug)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.request", version = 1)
)]
pub struct Request {
    pub source: String,
    /// 由内容持有者分配；宿主应拒绝已被后续修订替换的结果
    pub generation: u64,
    pub options: Options,
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.failure", version = 1)
)]
pub enum Failure {
    Unsupported,
    InvalidSource,
    UnsafeSource,
    SourceBudget,
    ComplexityBudget,
    GridBudget,
    Timeout,
    Cancelled,
    StaleGeneration,
    Backend,
    QueueFull,
}
#[derive(Clone, Debug)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.row", version = 1)
)]
pub struct Row {
    pub text: String,
    pub group: String,
}
#[derive(Clone, Debug)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.reply", version = 1)
)]
pub struct Reply {
    pub generation: u64,
    pub backend: String,
    pub rows: Vec<Row>,
    pub columns: u32,
    pub source_detail: bool,
    pub failure: Option<Failure>,
    pub diagnostic: String,
}
impl Reply {
    pub fn failed(request: &Request, failure: Failure, message: &str) -> Self {
        Self {
            generation: request.generation,
            backend: super::BACKEND.into(),
            rows: Vec::new(),
            columns: 0,
            source_detail: false,
            failure: Some(failure),
            diagnostic: message.into(),
        }
    }
}

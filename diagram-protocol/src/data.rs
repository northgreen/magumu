//! 图表协议只携带拥有型数据和语义组，不携带颜色、HTML或终端命令
#[cfg(feature = "component")]
use composition_compat::ComponentValue;

/// 单次布局预算；validate 在进入后端前检查数值范围
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.options", version = 1)
)]
pub struct Options {
    /// 允许的最大显示列数，不按 UTF-8 字节数计宽
    pub max_columns: u32,
    /// 允许的最大文本行数
    pub max_rows: u32,
    /// 行数乘最宽显示列数的上限
    pub max_cells: u32,
    /// 布局耗时上限；同步后端返回后检查，硬超时须由宿主终止子进程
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
/// 源码与宿主分配的修订身份；DTO 不携带进程、终端或取消句柄
#[derive(Clone, Debug)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.request", version = 1)
)]
pub struct Request {
    /// 原始 Mermaid 源码，布局失败后由宿主继续保留展示
    pub source: String,
    /// 由内容持有者分配；宿主应拒绝已被后续修订替换的结果
    pub generation: u64,
    /// 本次准备的显示预算及详情偏好
    pub options: Options,
}
/// 布局和宿主调度的显式失败分类，失败时不应发布部分图表
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.failure", version = 1)
)]
pub enum Failure {
    /// 图表头不在支持集合中
    Unsupported,
    /// 语法错误或上游报告跳过语句
    InvalidSource,
    /// 含外链、HTML、指令或不允许的控制字符
    UnsafeSource,
    /// 源码字节超过上限
    SourceBudget,
    /// 语句、词元或标点复杂度超过上限
    ComplexityBudget,
    /// 选项或输出网格超过预算
    GridBudget,
    /// 布局或宿主等待超过期限
    Timeout,
    /// 宿主已取消本次准备
    Cancelled,
    /// 宿主观察到内容修订已替换该请求
    StaleGeneration,
    /// 布局 panic 或其他后端失败
    Backend,
    /// 宿主准备队列没有剩余容量
    QueueFull,
}
/// 不含终端控制序列的一行布局文本及其语义样式组
#[derive(Clone, Debug)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.row", version = 1)
)]
pub struct Row {
    /// 按显示列校验过的纯文本
    pub text: String,
    /// 宿主映射到主题的语义组名，不是颜色或终端命令
    pub group: String,
}
/// 单次准备的完整结果；失败时 rows 为空，diagnostic 供宿主解释回退原因
#[derive(Clone, Debug)]
#[cfg_attr(feature = "component", derive(ComponentValue))]
#[cfg_attr(
    feature = "component",
    component_value(name = "ui.diagram.reply", version = 1)
)]
pub struct Reply {
    /// 对应 Request 的内容代次，宿主提交前仍须核对当前代次
    pub generation: u64,
    /// 产出结果的布局后端身份
    pub backend: String,
    /// 成功结果的文本行，失败结果不含部分布局
    pub rows: Vec<Row>,
    /// 最宽行的 Unicode 显示列数
    pub columns: u32,
    /// 宿主展示状态，失败构造器及原生布局结果均置为 false
    pub source_detail: bool,
    /// None 为成功；Some 为显式失败及源码回退
    pub failure: Option<Failure>,
    /// 面向宿主的诊断文本；成功时为空
    pub diagnostic: String,
}
impl Reply {
    /// 绑定原请求代次并生成没有部分输出的失败结果，不改变请求或启动重试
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

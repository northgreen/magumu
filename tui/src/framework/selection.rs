//! 输出选择只保存源坐标与校验摘要；正文继续由Buffer及排版缓存持有。
/// 源行与UTF-8字素起点，独立于窗口宽度和终端单元格。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourcePoint {
    /// 源行零起点索引。
    pub line: usize,
    /// 行内UTF-8字节位置。
    pub byte: usize,
}
/// 只读输出模式；与编辑器模式及列表选择相互独立。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputMode {
    /// 没有活动选区。
    #[default]
    Browse,
    /// 按完整字素选择，包含头尾字素。
    Visual,
    /// 按完整逻辑源行选择。
    VisualLine,
}
/// 每个Window独立保存的输出选区；没有正文副本或组件能力句柄。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputSelection {
    /// 活动选择形态。
    pub mode: OutputMode,
    /// 起点源锚点。
    pub anchor: SourcePoint,
    /// 当前源锚点。
    pub head: SourcePoint,
    /// 两端选中字素之前的来源摘要，追加正文保持有效。
    pub guards: [u64; 2],
    /// 原内容提供者的宿主身份标签；零代表内置无owner来源。
    pub owner: Option<u64>,
    /// 原Buffer身份，重绑后拒绝旧选区。
    pub buffer: Option<super::BufferId>,
    /// 原分页索引，换页后旧选区失效。
    pub page: usize,
    /// 最近完成源校验的Buffer修订；paint只比较该修订，不复制正文。
    pub revision: u64,
    /// 鼠标左键拖动状态。
    pub dragging: bool,
}
impl OutputSelection {
    /// 返回升序的包含式源坐标。
    pub fn ordered(&self) -> (SourcePoint, SourcePoint) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
    /// 清除选择与拖动状态。
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

//! 从冻结视图逐组读取原文，生成有界摘要候选。
use crate::{
    ContextBuilder, ContextModel, Id, LocalFuture, Message, Result, Summary,
};
use std::{ops::Range, rc::Rc};
use tokio_util::sync::CancellationToken;

/// 冷摘要的字节准入；模型 token 预算仍由 [`ContextBuilder`] 单独控制。
#[derive(Clone, Copy, Debug)]
pub struct FrozenSummaryLimits {
    /// 单组原始 `Message` JSON 数组的最大 UTF-8 字节数。
    pub read_bytes: usize,
    /// 单次模型请求的 user 正文上限，包含来源标签或合并指令。
    pub input_bytes: usize,
    /// 最终 `Summary.text` 的字节上限，包含来源说明。
    pub summary_bytes: usize,
}

/// 摘要所消费的固定来源范围与模型预算。
pub struct FrozenSummaryInput<'a> {
    /// 与读取能力绑定的会话。
    pub session: Id,
    /// 同一冻结视图的项目。
    pub project: &'a str,
    /// 冻结时原文条数，包括保留的最新消息。
    pub absolute_total: usize,
    /// 宿主在固定视图上选出的连续闭合范围。
    ///
    /// 起点位于最后一个含墓碑的组之后，终点位于保留的末四条之前。
    /// 起止均为绝对 ordinal，且必须落在完整组边界上。
    pub range: Range<usize>,
    /// 模型上下文和输出预留。
    pub builder: &'a ContextBuilder,
    /// 提供者的可选输出 token 上限。
    pub output_limit: Option<usize>,
    /// 冷路径的字节准入。
    pub limits: FrozenSummaryLimits,
}

/// 在固定视图上取从 `start` 起的一个完整原文组。
#[derive(Clone, Copy, Debug)]
pub struct SummaryGroupRequest {
    /// 必须从该绝对 ordinal 开始。
    pub start: usize,
    /// 允许读取的区间终点（不含）；末组中断依据由宿主在冻结计划中确认。
    pub end: usize,
    /// 加载正文前须通过的单组序列化字节预算。
    pub max_bytes: usize,
}

/// 工具组的冻结闭合证据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryGroupEnd {
    /// 组没有待完成调用。
    Complete,
    /// 组仍有待完成调用，其后第一条原文为非工具消息，确认历史中断。
    Interrupted,
}

/// 已完整返回的原文组，按绝对 ordinal 连续排列。
#[derive(Debug)]
pub struct FrozenSummaryGroup {
    /// 第一条消息的绝对 ordinal。
    pub start: usize,
    /// 原始消息，包括实际工具回执及持久化的全部字段。
    pub messages: Vec<Message>,
    /// 由同一冻结视图确认的闭合原因。
    pub end: SummaryGroupEnd,
}

/// Maximum number of groups in a compact delivery page.
pub const MAX_SUMMARY_GROUP_PAGE_ITEMS: usize = 128;

/// Maximum combined JSON array bytes of a compact delivery page.
pub const MAX_SUMMARY_GROUP_PAGE_BYTES: usize = 1024 * 1024;

/// 绑定同一受管视图的读取能力。
///
/// 实现应从目录或有限分页判定组边界、可见性及字节准入，在整组反序列化
/// 前拒绝超额，返回 [`crate::Failure::SummaryLimit`] 的 ReadBytes 阶段。
/// 分页循环响应 `cancel`，返回前排空这次读取；失效视图以明确失败结束。
/// 宿主保留覆盖证明与发布时的版本复核。
pub trait FrozenSummarySource {
    /// 按冻结位置读取；缺口、墓碑、开放工具组或跨视图读取均应报错。
    fn read_group(
        &self,
        request: SummaryGroupRequest,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<FrozenSummaryGroup>>;

    /// Return a nonempty prefix of complete groups beginning at `request.start`.
    ///
    /// Groups must be consecutive and individually satisfy `request.max_bytes`.
    /// Pages with multiple groups also satisfy both compact page limits. A
    /// single group may use the full per-group budget. Authorize all delivered
    /// sources before returning and drain any in-flight read before cancelling.
    fn read_group_page(
        &self,
        request: SummaryGroupRequest,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<Vec<FrozenSummaryGroup>>> {
        let read = self.read_group(request, cancel);
        Box::pin(async move { Ok(vec![read.await?]) })
    }
}

/// 冷摘要字节或 token 准入的失败位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryLimitStage {
    /// 原始组序列化字节数。
    ReadBytes,
    /// 单组渲染后的 user 正文字节数。
    GroupInputBytes,
    /// 单组完整模型请求的估计 input token 数。
    GroupInputTokens,
    /// 合并请求的 user 正文字节数。
    MergeInputBytes,
    /// 合并完整模型请求的估计 input token 数。
    MergeInputTokens,
    /// 摘要片段与来源说明合计的字节数。
    SummaryBytes,
}

/// 逐组生成摘要候选。宿主须保有冻结视图，并在候选提交前复核版本。
///
/// 模型生成使用本地任务，调用方应在 `LocalSet` 内执行并等待取消排空。
pub async fn compress_frozen(
    input: FrozenSummaryInput<'_>,
    source: &dyn FrozenSummarySource,
    model: Rc<dyn ContextModel>,
    cancel: CancellationToken,
) -> Result<Option<Summary>> {
    crate::context::cold_summary::compress(input, source, model, cancel).await
}

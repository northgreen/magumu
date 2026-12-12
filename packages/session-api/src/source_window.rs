//! 冻结来源工作集；区间坐标始终属于原始会话。
use crate::entity_query::{EntityMetadata, EntityView};
use crate::{
    ContextMaterialization, Id, Message, RecoveryState, SourceEntry, Summary,
};

/// 连续原文片段，不为未加载历史分配占位消息。
#[derive(Clone, Copy)]
pub struct SourceSegment<'a> {
    /// 原始会话中的起始坐标。
    pub start: usize,
    /// 本片段完整消息，保留调用、图片与重放信息。
    pub messages: &'a [Message],
    /// 与消息逐项对应的稳定来源。
    pub sources: &'a [SourceEntry],
}

/// 发布时必须重新核验的固定存储视图和实体版本。
#[derive(Clone, Copy)]
pub struct SourceReadSet<'a> {
    /// 固定持久根；内存会话可为空。
    pub view: Option<&'a EntityView>,
    /// 摘要、物化及恢复操作所读取的实体版本。
    pub entities: &'a [EntityMetadata],
}

/// 宿主已核验的前缀版本索引，不能从正文缺失推导其有效性。
#[derive(Clone, Debug)]
pub struct ValidSourceCover {
    /// 所属会话。
    pub session: Id,
    /// 所属项目。
    pub project: String,
    /// 当前上下文修订。
    pub context_revision: u64,
    /// 当前恢复修订。
    pub recovery_revision: u64,
    /// 当前物化代次。
    pub epoch: u64,
    /// 已核验来源的绝对前缀终点。
    pub end: usize,
    /// 采用来源目录滚动编码的前缀指纹。
    pub source_digest: u64,
    /// 已核验可见性指纹。
    pub visibility_digest: u64,
    /// 已核验摘要及分层历史指纹。
    pub summaries_digest: u64,
    /// 签发该索引时的固定根。
    pub view: Option<EntityView>,
}

/// 算法消费的冻结借用视图；不执行加载或持久化。
#[derive(Clone, Copy)]
pub struct SourceWindow<'a> {
    /// 会话身份。
    pub session: Id,
    /// 项目身份。
    pub project: &'a str,
    /// 上下文修订。
    pub context_revision: u64,
    /// 恢复账本修订。
    pub recovery_revision: u64,
    /// 物化代次。
    pub epoch: u64,
    /// 原文总量，与当前加载量独立。
    pub absolute_total: usize,
    /// 有序且互不重叠的真实片段。
    pub segments: &'a [SourceSegment<'a>],
    /// 选入的摘要。
    pub summaries: &'a [Summary],
    /// 选入的恢复操作、保护和历史层；sources 不用作坐标索引。
    pub recovery: &'a RecoveryState,
    /// 选入的物化基线。
    pub materialization: Option<&'a ContextMaterialization>,
    /// 宿主显式核验的摘要覆盖索引。
    pub valid_covers: &'a [ValidSourceCover],
    /// 稳定存储读集，连同各片段的 SourceRef 一起参与发布。
    pub read_set: SourceReadSet<'a>,
}

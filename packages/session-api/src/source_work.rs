//! 执行工作集的拥有型传输；片段始终保留原始会话坐标。
use crate::entity_query::{EntityMetadata, EntityView};
use crate::source_window::{
    SourceReadSet, SourceSegment, SourceWindow, ValidSourceCover,
};
use crate::{
    ContextMaterialization, Id, Message, RecoveryState, SourceEntry, Summary,
};
use composition_compat::{ComponentValue, PortableValue};

/// 当前请求实际加载的连续原文片段。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.owned_source_segment", version = 1)]
pub struct OwnedSourceSegment {
    /// 原始会话中的绝对起点。
    pub start: usize,
    /// 本片段完整消息。
    pub messages: Vec<Message>,
    /// 与消息逐项对应的来源，ordinal 保持绝对坐标。
    pub sources: Vec<SourceEntry>,
}

/// 宿主核验后签发的覆盖元数据；正文缺失本身不构成核验。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.owned_source_cover", version = 1)]
pub struct OwnedSourceCover {
    /// 所属会话。
    pub session: Id,
    /// 所属项目。
    pub project: String,
    /// 上下文修订。
    pub context_revision: u64,
    /// 恢复修订。
    pub recovery_revision: u64,
    /// 物化代次。
    pub epoch: u64,
    /// 已核验前缀的绝对终点。
    pub end: usize,
    /// 来源目录滚动指纹。
    pub source_digest: u64,
    /// 可见性指纹。
    pub visibility_digest: u64,
    /// 摘要及分层历史指纹。
    pub summaries_digest: u64,
    /// 核验采用的固定持久根。
    pub view: Option<EntityView>,
}
impl OwnedSourceCover {
    /// 转为领域算法接受的已核验覆盖。
    pub fn borrowed(&self) -> ValidSourceCover {
        ValidSourceCover {
            session: self.session,
            project: self.project.clone(),
            context_revision: self.context_revision,
            recovery_revision: self.recovery_revision,
            epoch: self.epoch,
            end: self.end,
            source_digest: self.source_digest,
            visibility_digest: self.visibility_digest,
            summaries_digest: self.summaries_digest,
            view: self.view.clone(),
        }
    }
}

/// 请求持有的真实片段、选中恢复信息和发布读集。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.owned_source_window", version = 1)]
pub struct OwnedSourceWindow {
    /// 会话身份。
    pub session: Id,
    /// 项目身份。
    pub project: String,
    /// 冻结上下文修订。
    pub context_revision: u64,
    /// 冻结恢复修订。
    pub recovery_revision: u64,
    /// 冻结物化代次。
    pub epoch: u64,
    /// 原文总量，与加载量独立。
    pub absolute_total: usize,
    /// 有序且互不重叠的实际加载片段。
    pub segments: Vec<OwnedSourceSegment>,
    /// 本次选中的摘要。
    pub summaries: Vec<Summary>,
    /// 只登记本次来源及所需恢复操作的派生状态。
    pub recovery: RecoveryState,
    /// 已核验的物化基线。
    pub materialization: Option<ContextMaterialization>,
    /// 宿主签发的前缀覆盖。
    pub valid_covers: Vec<OwnedSourceCover>,
    /// 固定持久根；内存快照准备可为空。
    pub view: Option<EntityView>,
    /// 发布时需要重新核验的实体版本。
    pub entities: Vec<EntityMetadata>,
}
impl OwnedSourceWindow {
    /// 提交只传回读取凭据，避免再次复制消息正文。
    pub fn publication(&self) -> SourceWindowPublication {
        SourceWindowPublication {
            session: self.session,
            context_revision: self.context_revision,
            recovery_revision: self.recovery_revision,
            epoch: self.epoch,
            absolute_total: self.absolute_total,
            sources: self
                .segments
                .iter()
                .flat_map(|segment| segment.sources.iter().cloned())
                .collect(),
            covers: self.valid_covers.clone(),
            view: self.view.clone(),
            entities: self.entities.clone(),
        }
    }
    /// 借用真实片段；临时片段及覆盖由调用方持有至算法返回。
    pub fn borrowed<'a>(
        &'a self,
        segments: &'a [SourceSegment<'a>],
        covers: &'a [ValidSourceCover],
    ) -> SourceWindow<'a> {
        SourceWindow {
            session: self.session,
            project: &self.project,
            context_revision: self.context_revision,
            recovery_revision: self.recovery_revision,
            epoch: self.epoch,
            absolute_total: self.absolute_total,
            segments,
            summaries: &self.summaries,
            recovery: &self.recovery,
            materialization: self.materialization.as_ref(),
            valid_covers: covers,
            read_set: SourceReadSet {
                view: self.view.as_ref(),
                entities: &self.entities,
            },
        }
    }
    /// 建立借用片段目录，只分配与工作集片段数相同的轻量条目。
    pub fn borrowed_segments(&self) -> Vec<SourceSegment<'_>> {
        self.segments
            .iter()
            .map(|segment| SourceSegment {
                start: segment.start,
                messages: &segment.messages,
                sources: &segment.sources,
            })
            .collect()
    }
    /// 建立领域覆盖目录。
    pub fn borrowed_covers(&self) -> Vec<ValidSourceCover> {
        self.valid_covers
            .iter()
            .map(OwnedSourceCover::borrowed)
            .collect()
    }
}

/// 发布时核对的来源及版本凭据，完全独立于归档正文。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.source_window_publication", version = 1)]
pub struct SourceWindowPublication {
    /// 会话身份。
    pub session: Id,
    /// 上下文修订。
    pub context_revision: u64,
    /// 恢复修订。
    pub recovery_revision: u64,
    /// 物化代次。
    pub epoch: u64,
    /// 冻结来源总数。
    pub absolute_total: usize,
    /// 实际加载的来源身份。
    pub sources: Vec<SourceEntry>,
    /// 宿主签发的覆盖。
    pub covers: Vec<OwnedSourceCover>,
    /// 固定持久根。
    pub view: Option<EntityView>,
    /// 实体版本读集。
    pub entities: Vec<EntityMetadata>,
}

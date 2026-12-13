//! 冻结会话的历史投影、物化、恢复及压缩算法。
//!
//! 宿主负责 core 作用域、费用准入、事实复核和 checkpoint 提交。
//! 本包只持有冻结输入，生成带来源身份的候选。
mod builder;
mod context;
pub mod context_usage;
pub mod counting;
mod failure;
pub mod frozen_summary;
mod identity;
pub mod inspection;
pub mod instructions;
mod model;
mod prepare;
pub mod runtime_prompt;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod usage_tests;
pub mod window;

use Failure as Error;
use SummaryEvent as ModelEvent;
pub use builder::ContextBuilderExt;
pub use context::PromptInstructionsExt;
pub use context::*;
pub use context_usage::{ContextUsageExt, UsageLayout, UsageWeights};
pub use failure::{Failure, Result};
pub use frozen_summary::{
    FrozenSummaryGroup, FrozenSummaryInput, FrozenSummaryLimits,
    FrozenSummarySource, SummaryGroupEnd, SummaryGroupRequest,
    SummaryLimitStage, compress_frozen,
};
pub use identity::ProjectIdentityExt;
pub use instructions::InstructionSnapshotExt;
pub use magumu_model::prompt_cache::prompt_cache_scope;
pub use magumu_session_api::{
    Compartment, ContentBlock, ContextBuilder, ContextMaterialization,
    ContextUsage, ContextUsagePart, ContextUsageSegment, FrozenProjectionEntry,
    HistoryHit, Id, InstructionSection, MaterializationReason, Message,
    ModelRequest, ProjectionOperation, ProjectionProtection, ProjectionStats,
    ProjectionStatus, PromptInstructions, RecoveryError, RecoveryResult,
    RecoveryState, Session, SourceCall, SourceEntry, SourcePage, SourcePart,
    SourceRangePage, SourceRef, Summary, ToolCall,
};
pub use magumu_tools_provider::ToolSpec;
pub use model::{ContextModel, LocalFuture, SummaryEvent, TokenInput};
pub use prepare::{Candidate, PrepareInput, SessionContextExt, prepare};
pub use runtime_prompt::RuntimePromptExt;
pub use window::{
    PrepareWindowInput, WindowCandidate, WindowFailure, prepare_window,
};

/// 空闲到期与时钟回退共用的物化失效规则。
pub fn materialization_expired(
    materialization: &ContextMaterialization,
    now: u64,
) -> bool {
    now < materialization.last_used_ms
        || now.saturating_sub(materialization.last_used_ms)
            >= MATERIALIZATION_IDLE_MS
}

/// 冻结物化 DTO 的空闲状态判断。
pub trait ContextMaterializationExt {
    /// 空闲到期与时钟回退均使缓存过期。
    fn expired(&self, now: u64) -> bool;
}
impl ContextMaterializationExt for ContextMaterialization {
    fn expired(&self, now: u64) -> bool {
        materialization_expired(self, now)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

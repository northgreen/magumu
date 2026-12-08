//! 会话恢复账本和物化候选的拥有型容量。
use super::*;

fields!(
    RecoveryState,
    tool_selection,
    materialized,
    deleted_sources,
    knowledge_publications,
    project,
    sources,
    operations,
    restored,
    stats,
    compartments
);
fields!(ProjectIdentity, id);
fields!(SourceEntry, reference);
fields!(SourceRef, project, call);
fields!(SourceCall, provider_id);
fields!(ProjectionOperation, source);
fields!(ProjectionStats, rebuild_reason);
fields!(Compartment, sources, text, generator);
fields!(
    ContextMaterialization,
    system,
    model,
    project,
    m0,
    m1,
    entries,
    runtime
);
fields!(magumu_session_api::RuntimeProjectionEntry, content);
fields!(FrozenProjectionEntry, projected);
fields!(capability::Selection, tools);
fields!(capability::ResolvedTool, name, sources);
fields!(capability::Source, name);
fields!(instructions::InstructionInventory, digest, sources);
fields!(ContextUsage, segments);
impl Heap for ContextUsageSegment {
    fn heap(&self) -> usize {
        0
    }
}

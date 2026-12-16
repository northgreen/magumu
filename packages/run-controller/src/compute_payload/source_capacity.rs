//! 只统计实际装载来源片段及发布读集，归档总数仅占标量空间。
use super::*;
use magumu_session_api::entity_query::{EntityKey, EntityMetadata, EntityView};
use magumu_session_api::source_work::{
    OwnedSourceCover, OwnedSourceSegment, OwnedSourceWindow,
    SourceWindowPublication,
};

fields!(OwnedSourceSegment, messages, sources);
fields!(magumu_context::SummarizedProjection, note);
fields!(components::context::ColdFold, summary);
fields!(EntityKey, namespace, owner, key);
fields!(
    OwnedSourceWindow,
    project,
    segments,
    summaries,
    recovery,
    materialization,
    valid_covers,
    view,
    entities
);
fields!(OwnedSourceCover, project, view);
fields!(SourceWindowPublication, sources, covers, view, entities);

impl Heap for magumu_session_api::history::FrozenView {
    fn heap(&self) -> usize {
        self.scope.project.capacity() + self.binding.capacity()
    }
}

impl Heap for EntityView {
    fn heap(&self) -> usize {
        self.binding.capacity()
    }
}

impl Heap for EntityMetadata {
    fn heap(&self) -> usize {
        sum(&[self.key.heap(), self.digest.capacity()])
    }
}

impl Heap for components::context::WindowProjection {
    fn heap(&self) -> usize {
        let path = match &self.workspace {
            protocol::PathValue::Unix { bytes } => bytes.0.capacity(),
            protocol::PathValue::Windows { units } => {
                units.capacity().saturating_mul(size_of::<u16>())
            }
        };
        sum(&[
            path,
            self.role.heap(),
            self.replay_domain.heap(),
            self.work.heap(),
            self.cold_fold.heap(),
            self.system.heap(),
            self.live.heap(),
            self.tools.heap(),
            self.model.heap(),
        ])
    }
}

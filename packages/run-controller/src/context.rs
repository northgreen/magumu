use crate::{Message, Model, Result, Session, Summary, ToolSpec};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;
mod model_adapter;
use magumu_context::ContextBuilderExt as DomainBuilder;
pub use magumu_context::{
    Compartment, ContextBuilder, ContextMaterialization, FrozenProjectionEntry,
    HISTORY_SINCE_EMPTY, HistorianPlan, HistoryHit, InstructionSection,
    MATERIALIZATION_IDLE_MS, MaterializationReason, ProjectionOperation,
    ProjectionProtection, ProjectionStats, ProjectionStatus,
    PromptInstructions, RecoveryError, RecoveryResult, RecoveryState,
    SourceCall, SourceEntry, SourcePage, SourcePart, SourceRangePage,
    SourceRef, digest, runtime_context_message, synchronize,
};
pub(crate) use magumu_context::{
    MaterializedProjection, PromptInstructionsExt, RecoveryStateExt,
};
use model_adapter::{BorrowedModel, OwnedModel};

#[allow(async_fn_in_trait)]
pub trait RuntimeContextBuilderExt {
    fn budget(&self) -> Result<usize>;
    fn build(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
    ) -> Result<(Vec<Message>, usize)>;
    fn build_instructions(
        &self,
        session: &Session,
        system: &PromptInstructions,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
    ) -> Result<(Vec<Message>, usize)>;
    fn needs_compression(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
    ) -> bool;
    fn reclaim_opportunity(&self, session: &Session) -> Result<bool>;
    fn materialize_frozen(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
        identity: &str,
    ) -> Result<MaterializedProjection>;
    async fn compress(
        &self,
        session: &Session,
        model: Rc<dyn Model>,
        cancel: CancellationToken,
    ) -> Result<Option<Summary>>;
    async fn compress_with_limit(
        &self,
        session: &Session,
        model: Rc<dyn Model>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<Option<Summary>>;
    async fn compress_with_output_limit(
        &self,
        session: &Session,
        model: Rc<dyn Model>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<Option<Summary>>;
}
impl RuntimeContextBuilderExt for ContextBuilder {
    fn budget(&self) -> Result<usize> {
        DomainBuilder::budget(self).map_err(Into::into)
    }
    fn build(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
    ) -> Result<(Vec<Message>, usize)> {
        DomainBuilder::build(
            self,
            session,
            system,
            live,
            tools,
            &BorrowedModel(model),
        )
        .map_err(Into::into)
    }
    fn build_instructions(
        &self,
        session: &Session,
        system: &PromptInstructions,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
    ) -> Result<(Vec<Message>, usize)> {
        DomainBuilder::build_instructions(
            self,
            session,
            system,
            live,
            tools,
            &BorrowedModel(model),
        )
        .map_err(Into::into)
    }
    fn needs_compression(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
    ) -> bool {
        DomainBuilder::needs_compression(
            self,
            session,
            system,
            live,
            tools,
            &BorrowedModel(model),
        )
    }
    fn reclaim_opportunity(&self, session: &Session) -> Result<bool> {
        DomainBuilder::reclaim_opportunity(self, session).map_err(Into::into)
    }
    fn materialize_frozen(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn Model,
        identity: &str,
    ) -> Result<MaterializedProjection> {
        DomainBuilder::materialize_frozen(
            self,
            session,
            system,
            live,
            tools,
            &BorrowedModel(model),
            identity,
        )
        .map_err(Into::into)
    }
    async fn compress(
        &self,
        session: &Session,
        model: Rc<dyn Model>,
        cancel: CancellationToken,
    ) -> Result<Option<Summary>> {
        RuntimeContextBuilderExt::compress_with_limit(
            self, session, model, cancel, None,
        )
        .await
    }
    async fn compress_with_limit(
        &self,
        session: &Session,
        model: Rc<dyn Model>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<Option<Summary>> {
        DomainBuilder::compress_with_output_limit(
            self,
            session,
            Rc::new(OwnedModel(model)),
            cancel,
            limit,
        )
        .await
        .map_err(Into::into)
    }
    async fn compress_with_output_limit(
        &self,
        session: &Session,
        model: Rc<dyn Model>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<Option<Summary>> {
        RuntimeContextBuilderExt::compress_with_limit(
            self, session, model, cancel, limit,
        )
        .await
    }
}
pub async fn generate_compartments(
    plan: HistorianPlan,
    builder: ContextBuilder,
    model: Rc<dyn Model>,
    cancel: CancellationToken,
) -> Result<Vec<Compartment>> {
    magumu_context::generate_compartments(
        plan,
        builder,
        Rc::new(OwnedModel(model)),
        cancel,
    )
    .await
    .map_err(Into::into)
}

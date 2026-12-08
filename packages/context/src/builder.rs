//! 冻结预算 DTO 的算法扩展。
use crate::context::AlgorithmBuilder;
use crate::*;
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

impl From<&ContextBuilder> for AlgorithmBuilder {
    fn from(value: &ContextBuilder) -> Self {
        Self {
            limit: value.limit,
            output_reserve: value.output_reserve,
            margin: value.margin,
        }
    }
}

/// 公共预算 DTO 的投影与摘要算法。
#[allow(async_fn_in_trait)]
pub trait ContextBuilderExt {
    /// 输入硬预算。
    fn budget(&self) -> Result<usize>;
    /// 以角色正文构造受预算约束的消息。
    fn build(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> Result<(Vec<Message>, usize)>;
    /// 使用已冻结的分层指令。
    fn build_instructions(
        &self,
        session: &Session,
        system: &PromptInstructions,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> Result<(Vec<Message>, usize)>;
    /// 同一预算下的软阈值判断。
    fn needs_compression(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> bool;
    /// 生成摘要候选；宿主负责核验和发布。
    async fn compress(
        &self,
        session: &Session,
        model: Rc<dyn ContextModel>,
        cancel: CancellationToken,
    ) -> Result<Option<Summary>>;
    /// 保留提供者输出上限的摘要候选生成。
    async fn compress_with_output_limit(
        &self,
        session: &Session,
        model: Rc<dyn ContextModel>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<Option<Summary>>;
    /// 当前追加与空闲状态是否提供回收机会。
    fn reclaim_opportunity(&self, session: &Session) -> Result<bool>;
    /// 以冻结 system 正文生成物化候选。
    fn materialize_frozen(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
        model_name: &str,
    ) -> Result<MaterializedProjection>;
}
impl ContextBuilderExt for ContextBuilder {
    fn budget(&self) -> Result<usize> {
        AlgorithmBuilder::from(self).budget()
    }
    fn build(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> Result<(Vec<Message>, usize)> {
        AlgorithmBuilder::from(self).build(session, system, live, tools, model)
    }
    fn build_instructions(
        &self,
        session: &Session,
        system: &PromptInstructions,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> Result<(Vec<Message>, usize)> {
        AlgorithmBuilder::from(self)
            .build_instructions(session, system, live, tools, model)
    }
    fn needs_compression(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> bool {
        AlgorithmBuilder::from(self)
            .needs_compression(session, system, live, tools, model)
    }
    async fn compress(
        &self,
        session: &Session,
        model: Rc<dyn ContextModel>,
        cancel: CancellationToken,
    ) -> Result<Option<Summary>> {
        AlgorithmBuilder::from(self)
            .compress(session, model, cancel)
            .await
    }
    async fn compress_with_output_limit(
        &self,
        session: &Session,
        model: Rc<dyn ContextModel>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<Option<Summary>> {
        AlgorithmBuilder::from(self)
            .compress_with_limit(session, model, cancel, limit)
            .await
    }
    fn reclaim_opportunity(&self, session: &Session) -> Result<bool> {
        AlgorithmBuilder::from(self).reclaim_opportunity(session)
    }
    fn materialize_frozen(
        &self,
        session: &Session,
        system: &str,
        live: &str,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
        model_name: &str,
    ) -> Result<MaterializedProjection> {
        AlgorithmBuilder::from(self)
            .materialize_frozen(session, system, live, tools, model, model_name)
    }
}

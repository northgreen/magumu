//! 准备阶段只返回候选；事实校验、落盘和发布归宿主。
use crate::*;
use magumu_model::calculation::Snapshot;

/// 同一发布点冻结的借用输入。
pub struct PrepareInput<'a> {
    /// 原文和派生状态的冻结快照。
    pub session: &'a Session,
    /// 本次硬预算。
    pub builder: &'a ContextBuilder,
    /// 已冻结的分层可信指令。
    pub system: &'a PromptInstructions,
    /// 实时运行数据。
    pub live: &'a str,
    /// 已完成权限过滤的工具。
    pub tools: &'a [ToolSpec],
    /// 实际目标模型身份。
    pub model: &'a str,
}

/// 可提交的派生候选；携带生成输入的修订以供宿主重新核验。
pub struct Candidate {
    /// 原始会话身份。
    pub session: Id,
    /// 输入会话修订。
    pub source_revision: u64,
    /// 输入恢复账本修订。
    pub recovery_revision: u64,
    /// 输入物化代次。
    pub materialization_epoch: u64,
    /// 同一生成点的来源清单。
    pub instructions: instructions::InstructionInventory,
    /// 已通过最终校准预算的投影。
    pub projection: MaterializedProjection,
}

/// 生成候选，计数异步调用由注入的受管能力负责。
pub async fn prepare(
    input: PrepareInput<'_>,
    model: &dyn ContextModel,
) -> Result<Candidate> {
    let budget = input.builder.budget()?;
    let mut projection = match materialize(input.builder, &input, model) {
        Ok(projection) => projection,
        Err(Error::ContextBudgetExceeded) => {
            let provisional = ContextBuilder {
                limit: usize::MAX / 2,
                ..input.builder.clone()
            };
            materialize(&provisional, &input, model)?
        }
        Err(error) => return Err(error),
    };
    let mut tokens = measure(&projection, input.tools, model).await?;
    if tokens != projection.tokens
        || projection.materialization.budget != budget
    {
        let sizing = Sizing {
            model,
            factor: tokens as f64 / projection.tokens.max(1) as f64,
        };
        projection = materialize(input.builder, &input, &sizing)?;
        tokens = measure(&projection, input.tools, model).await?;
    }
    if tokens > budget {
        return Err(Error::ContextBudgetExceeded);
    }
    projection.tokens = tokens;
    Ok(Candidate {
        session: input.session.id,
        source_revision: input.session.context_revision,
        recovery_revision: input.session.recovery.revision,
        materialization_epoch: input.session.recovery.materialization_epoch,
        instructions: input.system.inventory(),
        projection,
    })
}

fn materialize(
    builder: &ContextBuilder,
    input: &PrepareInput<'_>,
    model: &dyn ContextModel,
) -> Result<MaterializedProjection> {
    builder.materialize_frozen(
        input.session,
        &input.system.assemble(),
        &input.system.render_runtime(input.live),
        input.tools,
        model,
        input.model,
    )
}

async fn measure(
    projection: &MaterializedProjection,
    tools: &[ToolSpec],
    model: &dyn ContextModel,
) -> Result<usize> {
    model
        .estimate(TokenInput::Request {
            messages: projection.messages.clone(),
            tools: tools.to_vec(),
        })
        .await
}

struct Sizing<'a> {
    model: &'a dyn ContextModel,
    factor: f64,
}
impl ContextModel for Sizing<'_> {
    fn token_input(&self, input: &TokenInput) -> Result<Snapshot> {
        self.model.token_input(input)
    }
    fn tokens(&self, text: &str) -> usize {
        (self.model.tokens(text) as f64 * self.factor).ceil() as usize
    }
    fn input_tokens(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<usize> {
        Ok(
            (self.model.input_tokens(messages, tools)? as f64 * self.factor)
                .ceil() as usize,
        )
    }
}

/// 会话的来源同步与候选准备扩展。
pub trait SessionContextExt {
    /// 为当前原文登记稳定来源，失败时保持原账本。
    fn synchronize_context(&mut self) -> RecoveryResult<()>;
}
impl SessionContextExt for Session {
    fn synchronize_context(&mut self) -> RecoveryResult<()> {
        synchronize(self)
    }
}

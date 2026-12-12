//! 有界工作集的请求准备与发布读集。
use crate::*;
pub use magumu_session_api::source_window::*;

/// 分页准备失败；宿主可据此补载或重新冻结。
#[derive(Debug)]
pub enum WindowFailure {
    /// 缺少指定绝对位置的完整原文或来源。
    MissingSource(usize),
    /// 覆盖索引与当前冻结修订或持久根失配。
    InvalidCover,
    /// 当前物化需要重新构建，必须补载完整组片段。
    RebuildRequired(MaterializationReason),
    /// 原文片段或稳定身份失配。
    InvalidSegment,
    /// 原有预算、模型或编码失败。
    Context(Failure),
}
impl From<Failure> for WindowFailure {
    fn from(error: Failure) -> Self {
        Self::Context(error)
    }
}
impl std::fmt::Display for WindowFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSource(index) => write!(f, "缺少绝对来源 {index}"),
            Self::InvalidCover => f.write_str("来源覆盖索引已失效"),
            Self::InvalidSegment => f.write_str("来源片段身份或区间失配"),
            Self::RebuildRequired(reason) => {
                write!(f, "需要补载重建：{}", reason.key())
            }
            Self::Context(error) => std::fmt::Display::fmt(error, f),
        }
    }
}
impl std::error::Error for WindowFailure {}

/// 有界准备的分层输入。
#[derive(Clone, Copy)]
pub struct PrepareWindowInput<'a> {
    /// 同一冻结点的来源工作集。
    pub window: SourceWindow<'a>,
    /// 硬预算。
    pub builder: &'a ContextBuilder,
    /// 已冻结可信指令。
    pub system: &'a PromptInstructions,
    /// 运行状态正文。
    pub live: &'a str,
    /// 权限过滤后的工具。
    pub tools: &'a [ToolSpec],
    /// 实际模型身份。
    pub model: &'a str,
}

/// 发布候选及需要重新核验的读集。
pub struct WindowCandidate<'a> {
    /// 现有物化候选。
    pub candidate: Candidate,
    /// 固定根与实体版本。
    pub read_set: SourceReadSet<'a>,
    /// 已消费的真实来源；ordinal 保持绝对坐标。
    pub sources: Vec<SourceEntry>,
    /// 复用前缀时的已核验覆盖，发布必须再次核验。
    pub covers: &'a [ValidSourceCover],
}

/// 重放有效物化并追加完整尾部；工作量只取决于活动片段。
pub async fn prepare_window<'a>(
    input: PrepareWindowInput<'a>,
    model: &dyn ContextModel,
) -> std::result::Result<WindowCandidate<'a>, WindowFailure> {
    let mut projection =
        crate::context::materialization::window::materialize(&input, model)?;
    let tokens = model
        .estimate(TokenInput::Request {
            messages: projection.messages.clone(),
            tools: input.tools.to_vec(),
        })
        .await?;
    if tokens > input.builder.budget()? {
        return Err(Failure::ContextBudgetExceeded.into());
    }
    projection.tokens = tokens;
    let window = input.window;
    Ok(WindowCandidate {
        candidate: Candidate {
            session: window.session,
            source_revision: window.context_revision,
            recovery_revision: window.recovery_revision,
            materialization_epoch: window.epoch,
            instructions: input.system.inventory(),
            projection,
        },
        read_set: window.read_set,
        sources: window
            .segments
            .iter()
            .flat_map(|segment| segment.sources.iter().cloned())
            .collect(),
        covers: window.valid_covers,
    })
}

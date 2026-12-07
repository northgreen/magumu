//! 已冻结的模型投影数据。
use crate::Message;
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};
/// 可观察的物化决策；固定枚举也保证扩展不能通过诊断原因写入任意正文。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.materialization_reason", version = 1)]
#[serde(rename_all = "snake_case")]
pub enum MaterializationReason {
    /// 首次构建。
    Initial,
    /// 重放已提交前缀。
    PrefixReplay,
    /// 模型身份变化。
    ModelChanged,
    /// 项目域变化。
    ProjectChanged,
    /// 可信规则正文变化。
    SystemChanged,
    /// 工具或权限过滤后的集合变化。
    ToolsChanged,
    /// 输入预算变化。
    BudgetChanged,
    /// 原文来源变化。
    SourceChanged,
    /// 删除、恢复或已应用回收改变可见性。
    VisibilityChanged,
    /// 新摘要发布，只刷新增量。
    HistoryPublished,
    /// 旧摘要改写或移除。
    HistoryReplaced,
    /// 空闲到期或时钟回退。
    IdleExpired,
    /// 新增内容达到输入压力。
    BudgetPressure,
    /// 累计增量需要折入基线。
    DeltaFold,
    /// 本地物化算法升级。
    RendererChanged,
    /// 缓存不能通过可信正文校验。
    InvalidMaterialization,
}
impl MaterializationReason {
    /// 固定日志与界面标签，不返回扩展可控的字符串。
    pub fn key(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::PrefixReplay => "prefix_replay",
            Self::ModelChanged => "model_changed",
            Self::ProjectChanged => "project_changed",
            Self::SystemChanged => "system_changed",
            Self::ToolsChanged => "tools_changed",
            Self::BudgetChanged => "budget_changed",
            Self::SourceChanged => "source_changed",
            Self::VisibilityChanged => "visibility_changed",
            Self::HistoryPublished => "history_published",
            Self::HistoryReplaced => "history_replaced",
            Self::IdleExpired => "idle_expired",
            Self::BudgetPressure => "budget_pressure",
            Self::DeltaFold => "delta_fold",
            Self::RendererChanged => "renderer_changed",
            Self::InvalidMaterialization => "invalid_materialization",
        }
    }
}

/// 没有实际请求活动达到此时长后，允许集中重建前缀；不启动定时请求。
pub const MATERIALIZATION_IDLE_MS: u64 = 300_000;
/// 稳定原文坐标；仅真正发生预算缩减的消息保留额外投影，避免复制全部历史。
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.frozen_projection_entry", version = 1)]
pub struct FrozenProjectionEntry {
    /// 原文ordinal，只由宿主建立，模型不能用其授予读取权限。
    pub ordinal: usize,
    /// None时从当前已验证原文重建；Some为冻结的预算/恢复投影。
    pub projected: Option<Message>,
}
/// 已发送的运行状态数据；身份由物化代次和记录位置共同确定。
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.runtime_projection_entry", version = 1)]
pub struct RuntimeProjectionEntry {
    /// 在完整模型请求中的固定位置，包含系统及历史基线槽位。
    pub position: usize,
    /// 已捕获的状态正文；渲染时始终使用普通用户数据角色。
    pub content: String,
}
/// 已物化的会话前缀与运行状态记录；原始历史仍由会话持有。
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.context_materialization", version = 3)]
pub struct ContextMaterialization {
    /// 本地物化算法格式；升级后只重建派生投影，不删除原文。
    pub format_version: u32,
    /// 实际发送的可信系统消息；规则签名变化时必须重新构造。
    pub system: Message,
    /// 完整重建代次；重放及M1软刷新不增加此值。
    pub epoch: u64,
    /// 当前模型别名，切换模型不能重用旧预算下的投影。
    pub model: String,
    /// 持久项目域，跨域不复用。
    pub project: String,
    /// 实际可信规则的内容签名，不含运行数据。
    pub system_digest: u64,
    /// 模型可见工具定义的有序签名，包含名称、说明与输入Schema。
    pub tools_digest: u64,
    /// 最近投影的工具选择来源摘要；执行准入独立复核实时来源。
    #[serde(default)]
    pub selection_digest: u64,
    /// 物化时的输入硬预算。
    pub budget: usize,
    /// 物化时已观测的原文数量。
    pub source_count: usize,
    /// 对应原文的稳定来源签名，防止重用改写或删除后的前缀。
    pub source_digest: u64,
    /// 墓碑、已应用回收和恢复保护的签名；pending登记不改变已发送投影。
    pub visibility_digest: u64,
    /// 已发布摘要和分层历史的签名。
    pub summaries_digest: u64,
    /// 已冻结的摘要前缀数量，只有追加发布可软刷新M1。
    pub summaries_count: usize,
    /// 已冻结的分层历史数量；旧层修改必须完整重建。
    pub compartments_count: usize,
    /// M0覆盖的摘要数；M1软刷新不推进此边界。
    pub baseline_summaries_count: usize,
    /// M0覆盖的分层历史数，用于累计增量上限。
    pub baseline_compartments_count: usize,
    /// M0稳定历史基线。
    pub m0: String,
    /// M1受控发布的摘要增量，通常为固定空占位。
    pub m1: String,
    /// 对应历史投影的源坐标，顺序即模型接收顺序。
    pub entries: Vec<FrozenProjectionEntry>,
    /// 状态变化时追加；摘要发布与重建将记录收拢为当前快照。
    #[serde(default)]
    pub runtime: Vec<RuntimeProjectionEntry>,
    /// 上次有效准备时间，重启后仍可判断空闲到期。
    pub last_used_ms: u64,
    /// 本代物化后完整请求的保守token数，限制重复压力重建。
    pub folded_tokens: usize,
    /// 最近一次决策的固定原因标签，供诊断使用；权限判断读取实时策略。
    pub reason: MaterializationReason,
}
impl ContextMaterialization {
    /// 当前状态在请求中的位置；后续原文追加保持此位置稳定。
    pub fn runtime_position(&self) -> Option<usize> {
        self.runtime.last().map(|entry| entry.position)
    }
    /// 将历史投影序号换算成含运行状态记录的请求位置。
    pub fn history_position(&self, index: usize) -> usize {
        let mut position = index + 3;
        for entry in &self.runtime {
            if entry.position <= position {
                position += 1;
            }
        }
        position
    }
    /// 空闲到期或时钟回退需要新物化，不以定时器主动调用模型。
    pub fn expired(&self, now: u64) -> bool {
        now < self.last_used_ms
            || now.saturating_sub(self.last_used_ms) >= MATERIALIZATION_IDLE_MS
    }
}

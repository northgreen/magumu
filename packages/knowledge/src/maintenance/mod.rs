//! 维护任务不继承前台工具或管理目录；模型只返回候选，事务发布前重验来源
mod budget;
pub use budget::SpendingStatus;
mod component;
mod condition;
mod config;
mod lease;
mod publish;
mod routing;
mod worker;
pub use condition::*;
pub use routing::{TaskModel, TaskModels, Thinking};

use crate::*;
pub use component::*;
use composition_compat::ComponentValue;
pub use config::*;
use futures_util::future::LocalBoxFuture;
use serde::{Deserialize, Serialize};
pub use worker::*;

/// 维护工作类别；免费条件检查与付费任务使用不同调度通道
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.job_kind", version = 1)]
pub enum JobKind {
    /// 复核事实的证据与适用性
    Verify,
    /// 合并重复事实
    Deduplicate,
    /// 从现有知识提炼问答
    ExtractPrimer,
    /// 只依赖外部可观察信号的免费条件检查
    EvaluateNotes,
    /// 对宿主提供的闭合前缀生成分层摘要
    Historian,
}

impl JobKind {
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Self::Verify => "verify",
            Self::Deduplicate => "deduplicate",
            Self::ExtractPrimer => "primer",
            Self::EvaluateNotes => "notes",
            Self::Historian => "historian",
        }
    }
}

/// 跨进程执行回执；数据库中的当前 holder/generation/expires 才是权威
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.lease", version = 1)]
pub struct JobLease {
    /// 工作键，与 JobKind 对应
    pub job: String,
    /// 申请者的非空唯一身份
    pub holder: String,
    /// 每次过期接管递增，旧执行者不得发布
    pub generation: u64,
    /// 获取回执时的 Unix 毫秒截止值；心跳可在库内延长
    pub expires_ms: u64,
}

/// Historian只接收闭合且持久化的不可变前缀；上下文协调器提供并复核这些锚点
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.closed_prefix", version = 1)]
pub struct ClosedPrefix {
    /// 原文会话身份
    pub session: String,
    /// 冻结时的会话修订，投影发布方须重验
    pub revision: u64,
    /// 闭合且已持久化的实际输入来源
    pub sources: Vec<SourceRef>,
    /// 供模型消费的前缀正文，最多 1MiB
    pub text: String,
    /// 与本轮摘要共同发布的投影操作身份
    pub projection_operations: Vec<String>,
}
/// 一层摘要候选，不能自行替换原文或推进投影账本
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.compartment", version = 1)]
pub struct Compartment {
    /// 1..=4 且同批不重复
    pub level: u32,
    /// 有界非空摘要正文
    pub summary: String,
    /// 必须与 ClosedPrefix.sources 完全一致
    pub sources: Vec<SourceRef>,
}
/// 待事务发布的维护动作；类型必须与运行的 JobKind 匹配
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.maintenance_action", version = 1)]
pub enum MaintenanceAction {
    /// 记录当前修订条件的下次检查时刻，不修改条目修订
    ScheduleCondition {
        /// 意图 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
        /// Unix 毫秒下次检查时刻
        next_check_ms: u64,
    },
    /// 将事实标记为已验证并保留证据
    Verify {
        /// 条目 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
        /// 有界非空证据
        evidence: String,
    },
    /// 标记事实验证已失效，不自动删除正文
    Expire {
        /// 条目 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
        /// 有界非空失效原因
        reason: String,
    },
    /// 原子发布合并事实并 supersede 旧事实
    Deduplicate {
        /// 至少两个不同事实的 (ID, revision)
        originals: Vec<(u64, u64)>,
        /// 保留实际输入来源的合并候选
        draft: Draft,
    },
    /// 发布问答候选
    Primer(Draft),
    /// 将条件成立的 Pending 意图转为 Ready
    Surface {
        /// 意图 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
        /// 外部条件成立的证据
        evidence: String,
    },
    /// 仅持久化分层摘要 handoff，投影由原文协调器确认
    History {
        /// 与输入完全相同的闭合锚点
        prefix: ClosedPrefix,
        /// 最多四层且来源一致的摘要
        compartments: Vec<Compartment>,
    },
}
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.usage", version = 1)]
/// 模型返回的实际使用量；不用于退还已经预留的额度
pub struct Usage {
    /// 实际输入 token
    pub input_tokens: u64,
    /// 实际输出 token
    pub output_tokens: u64,
}
/// 维护模型的受限输入，不包含前台管理能力
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.job_request", version = 2)]
pub struct JobRequest {
    /// 任务限定的推理策略，不继承工具或管理能力。
    pub thinking: Option<Thinking>,
    /// 工作类别，限制允许发布的 action
    pub kind: JobKind,
    /// 显式选择的维护模型
    pub model: String,
    /// 当前主体可读的知识版本
    pub entries: Vec<Entry>,
    /// 只有 Historian 可以且必须提供
    pub prefix: Option<ClosedPrefix>,
    /// 本次已预留的 token 总额
    pub max_tokens: u64,
    /// 空列表是完整白名单；从不复制前台权限或读取管理API
    pub tool_allowlist: Vec<String>,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.job_reply", version = 1)]
/// 模型或 checker 返回的候选；发布方仍须重验租约、来源与修订
pub struct JobReply {
    /// 同批最多 100 个事务动作
    pub actions: Vec<MaintenanceAction>,
    /// 本次真实用量，不得超过预留总额
    pub usage: Usage,
}

/// 可替换的维护生成能力，执行在 SQLite 事务之外
pub trait MaintenanceModel {
    /// 当前串行调用内的额外持久费用预留，调用完成后由 Runner 取走。
    /// 默认实现没有内部重试；宿主 Provider 每次重试先准入再计入此回执。
    fn take_retry_reservations(&self) -> (u64, u64) {
        (0, 0)
    }
    /// future被丢弃且cancel触发时，实现必须终止实际请求/子进程并回收资源
    fn generate(
        &self,
        request: JobRequest,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>>;
}

/// 外部条件检查器只能读取宿主显式授予的外部信号，不读取本次对话推测未来
pub trait ConditionChecker {
    /// 检查结构化 condition，返回外部证据或下次检查时间
    ///
    /// cancel 或 future 丢弃后实现须停止真实工作，不得从对话猜测条件成立
    fn check(
        &self,
        condition: Condition,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalBoxFuture<'_, Result<ConditionObservation>>;
}

#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.publication", version = 1)]
/// 已持久化的维护交接；不等于上下文投影已经应用
pub struct Publication {
    /// 发布时核对的工作租约
    pub lease: JobLease,
    /// 包含实际输入与动作依赖的来源集合
    pub sources: Vec<SourceRef>,
    /// 已原子提交的知识动作或待消费的历史 handoff
    pub actions: Vec<MaintenanceAction>,
    /// 已记录的实际用量
    pub usage: Usage,
    /// 本次发起前预留 token
    pub reserved_tokens: u64,
    /// 本次发起前预留微货币
    pub reserved_money_micros: u64,
}

//! 维护任务不继承前台工具或管理目录；模型只返回候选，事务发布前重验来源
mod budget;
pub use budget::SpendingStatus;
mod component;
mod condition;
mod config;
mod lease;
mod publish;
mod worker;
pub use condition::*;

use crate::*;
pub use component::*;
use composition_compat::ComponentValue;
pub use config::*;
use futures_util::future::LocalBoxFuture;
use serde::{Deserialize, Serialize};
pub use worker::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.job_kind", version = 1)]
pub enum JobKind {
    Verify,
    Deduplicate,
    ExtractPrimer,
    EvaluateNotes,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.lease", version = 1)]
pub struct JobLease {
    pub job: String,
    pub holder: String,
    pub generation: u64,
    pub expires_ms: u64,
}

/// Historian只接收闭合且持久化的不可变前缀；上下文协调器提供并复核这些锚点
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.closed_prefix", version = 1)]
pub struct ClosedPrefix {
    pub session: String,
    pub revision: u64,
    pub sources: Vec<SourceRef>,
    pub text: String,
    pub projection_operations: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.compartment", version = 1)]
pub struct Compartment {
    pub level: u32,
    pub summary: String,
    pub sources: Vec<SourceRef>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.maintenance_action", version = 1)]
pub enum MaintenanceAction {
    ScheduleCondition {
        id: u64,
        revision: u64,
        next_check_ms: u64,
    },
    Verify {
        id: u64,
        revision: u64,
        evidence: String,
    },
    Expire {
        id: u64,
        revision: u64,
        reason: String,
    },
    Deduplicate {
        originals: Vec<(u64, u64)>,
        draft: Draft,
    },
    Primer(Draft),
    Surface {
        id: u64,
        revision: u64,
        evidence: String,
    },
    History {
        prefix: ClosedPrefix,
        compartments: Vec<Compartment>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.usage", version = 1)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.job_request", version = 1)]
pub struct JobRequest {
    pub kind: JobKind,
    pub model: String,
    pub entries: Vec<Entry>,
    pub prefix: Option<ClosedPrefix>,
    pub max_tokens: u64,
    /// 空列表是完整白名单；从不复制前台权限或读取管理API
    pub tool_allowlist: Vec<String>,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.job_reply", version = 1)]
pub struct JobReply {
    pub actions: Vec<MaintenanceAction>,
    pub usage: Usage,
}

pub trait MaintenanceModel {
    /// future被丢弃且cancel触发时，实现必须终止实际请求/子进程并回收资源
    fn generate(
        &self,
        request: JobRequest,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>>;
}

/// 外部条件检查器只能读取宿主显式授予的外部信号，不读取本次对话推测未来
pub trait ConditionChecker {
    fn check(
        &self,
        condition: Condition,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalBoxFuture<'_, Result<ConditionObservation>>;
}

#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.publication", version = 1)]
pub struct Publication {
    pub lease: JobLease,
    pub sources: Vec<SourceRef>,
    pub actions: Vec<MaintenanceAction>,
    pub usage: Usage,
    pub reserved_tokens: u64,
    pub reserved_money_micros: u64,
}

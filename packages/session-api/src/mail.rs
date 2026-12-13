//! 邮件交付事实与当前调度等待视图。
use crate::Id;
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 邮件的持久交付进度；处理结果由关联 Run 与回复记录提供。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[serde(tag = "state", rename_all = "snake_case")]
#[component_value(name = "agent.mail_delivery", version = 2)]
pub enum MailDelivery {
    /// 旧存档中的邮件，仅保留历史展示，恢复时沿用此状态。
    #[default]
    Historical,
    /// 已保存，等待活动 Run 的下一次请求或空闲调度。
    Pending,
    /// 接收者已经销毁，邮件保留为终态记录。
    RecipientDestroyed,
    /// 已关联接收方的调度项。
    Queued {
        /// 处理邮件的执行轮次。
        execution: Id,
    },
    /// 已通过持久确认并获得接收方执行调用准入。
    Delivered {
        /// 实际接收 Run。
        run: Id,
        /// 本地模型的请求序号；外部 Agent 调用为 None。
        request_index: Option<usize>,
    },
}

/// 调度器当前观测的等待原因；每次调度重新计算。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[serde(tag = "reason", rename_all = "snake_case")]
#[component_value(name = "agent.scheduling_wait", version = 2)]
pub enum SchedulingWait {
    /// 接收 Agent 已停用。
    Disabled,
    /// Agent 正在处理另一执行项。
    Busy {
        /// 当前执行项。
        execution: Id,
    },
    /// 全局执行并发已满。
    GlobalCapacity,
    /// 当前模型执行并发已满。
    ModelCapacity,
    /// 重叠工作区已被活动 Agent 占用。
    Workspace {
        /// 占用 Agent。
        agent: Id,
    },
    /// 目标 Agent 的工作区需要重验。
    WorkspaceUnavailable,
    /// 等待显式任务的前置依赖或生命周期门控。
    Dependencies,
}

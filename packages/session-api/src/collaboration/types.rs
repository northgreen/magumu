//! 群协作的持久化与调用契约。
use crate::{ContentBlock, Id};
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 有限的消息传播预算。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.budget", version = 1)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// 单条传播路径允许的最大跳数。
    pub max_hops: u16,
    /// 同一根消息允许的累计投递数。
    pub max_deliveries: usize,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            max_hops: 8,
            max_deliveries: 64,
        }
    }
}
impl Budget {
    /// 校验正数及领域上限。
    pub fn validate(&self) -> Result<(), Failure> {
        if !(1..=64).contains(&self.max_hops)
            || !(1..=4096).contains(&self.max_deliveries)
        {
            return Err(Failure::Invalid {
                message: "传播预算须为 hops 1..64、deliveries 1..4096".into(),
            });
        }
        Ok(())
    }
}

/// 调用来源；Agent 身份与运行关联由宿主签发。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.principal", version = 1)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Principal {
    /// 可信用户入口。
    User,
    /// 已经宿主核对的模型来源。
    Agent {
        /// Agent 身份。
        agent: Id,
        /// 发起调用的运行。
        run: Id,
    },
}

/// 分别保留显式加入与自动匹配来源的成员。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.member", version = 1)]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// Agent 身份。
    pub agent: Id,
    /// 组内管理资格。
    pub manager: bool,
    /// 用户或管理员显式加入。
    pub explicit: bool,
    /// 自动成员规则当前命中。
    pub automatic: bool,
    /// 逐字匹配的兴趣词。
    #[serde(default)]
    pub interests: Vec<String>,
}
impl Member {
    /// 当前至少一种成员来源有效。
    pub fn effective(&self) -> bool {
        self.explicit || self.automatic
    }
}

/// 按精确角色名参与群组的自动规则。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.automatic_rule", version = 1)]
#[serde(deny_unknown_fields)]
pub struct AutomaticRule {
    /// 宿主角色目录中的精确名称。
    pub role: String,
    /// 该角色成员参与字面路由的兴趣词。
    pub interests: Vec<String>,
}

/// 自动参与的独立来源，角色来源始终保留角色身份。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.automatic_source", version = 1)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum AutomaticSource {
    /// 管理员显式设置的自动参与。
    Managed {
        /// 成员身份。
        agent: Id,
    },
    /// 当前角色规则命中的自动参与。
    Role {
        /// 成员身份。
        agent: Id,
        /// 命中的精确角色名称。
        role: String,
    },
}

/// 组内可显式提及的具名成员集合。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.member_group", version = 1)]
#[serde(deny_unknown_fields)]
pub struct MemberGroup {
    /// 集合名称。
    pub name: String,
    /// 去重后的成员身份。
    #[serde(default)]
    pub agents: Vec<Id>,
}

/// 具备独立成员、修订与预算的协作组。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.group", version = 1)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// 组身份。
    pub id: Id,
    /// 展示名称。
    pub name: String,
    /// 管理操作的比较交换修订。
    pub revision: u64,
    /// 始终保留管理资格的协调者。
    pub coordinator: Id,
    /// 成员及其来源。
    #[serde(default)]
    pub members: Vec<Member>,
    /// 显式提及集合。
    #[serde(default)]
    pub member_groups: Vec<MemberGroup>,
    /// 按角色自动参与的规则。
    #[serde(default)]
    pub automatic_rules: Vec<AutomaticRule>,
    /// 分别记录管理设置和角色命中的来源。
    #[serde(default)]
    pub automatic_sources: Vec<AutomaticSource>,
    /// 明确撤员后禁止自动重新加入的身份。
    #[serde(default)]
    pub automatic_exclusions: Vec<Id>,
    /// 当前暂停传播。
    pub paused: bool,
    /// 传播预算。
    pub budget: Budget,
}

/// 显式指定的消息接收对象。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.mention", version = 1)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Mention {
    /// 单个有效成员。
    Agent {
        /// 成员身份。
        agent: Id,
    },
    /// 具名成员集合。
    MemberGroup {
        /// 集合名称。
        name: String,
    },
}

/// 投递暂停的明确原因。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.delivery_block", version = 1)]
pub enum DeliveryBlock {
    /// 成员已移除。
    Removed,
    /// Agent 已禁用。
    Disabled,
    /// 当前会话已改变。
    SessionChanged,
    /// 传播预算耗尽。
    Budget,
    /// 群组已暂停。
    Paused,
}

/// 宿主持有并推进的投递事实。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.delivery_state", version = 1)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum DeliveryState {
    /// 等待插入工作历史。
    Queued,
    /// 已进入工作历史。
    Inserted {
        /// 实际历史序号。
        ordinal: usize,
    },
    /// 已由运行处理。
    Processed {
        /// 实际处理运行。
        run: Id,
    },
    /// 当前投递被阻止。
    Blocked {
        /// 明确原因。
        reason: DeliveryBlock,
    },
}

/// 分配稳定输入身份后的单个投递。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.delivery", version = 1)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    /// 接收 Agent。
    pub agent: Id,
    /// 接收会话。
    pub session: Id,
    /// 稳定输入身份。
    pub input: Id,
    /// 投递事实。
    pub state: DeliveryState,
}

/// 按接受顺序保存的群消息。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.message", version = 1)]
#[serde(deny_unknown_fields)]
pub struct GroupMessage {
    /// 消息身份。
    pub id: Id,
    /// 所属组。
    pub group: Id,
    /// 已签发的作者来源。
    pub author: Principal,
    /// 原始正文。
    pub text: String,
    /// 有序附件内容，合法性由宿主核对。
    #[serde(default)]
    pub blocks: Vec<ContentBlock>,
    /// 同组回复目标。
    pub reply_to: Option<Id>,
    /// 传播根消息。
    pub root: Id,
    /// 当前传播跳数。
    pub hops: u16,
    /// 已分配输入身份的接收记录。
    #[serde(default)]
    pub deliveries: Vec<Delivery>,
    /// 宿主接受时间，单位毫秒。
    pub created_ms: u64,
}

/// 工作历史到群消息的来源关联。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.origin", version = 1)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    /// 工作会话。
    pub session: Id,
    /// 工作历史序号。
    pub ordinal: usize,
    /// 来源组。
    pub group: Id,
    /// 来源消息。
    pub message: Id,
}

/// 用户与受管模型共用的领域动作。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.action", version = 2)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Action {
    /// 协调者为当前原消息显式选择新的接收者。
    Route {
        /// 所属群。
        group: Id,
        /// 原消息身份。
        message: Id,
        /// 选择接收者时观察到的群修订。
        revision: u64,
        /// 当前消息的路由修订，防止先前候选覆盖后续人工决定。
        routing_revision: u64,
        /// 明确接收者或具名成员组，提交时展开。
        mentions: Vec<Mention>,
    },
    /// 从明确群消息建立唯一Task，开始许可由调用者显式提供。
    CreateTask {
        /// 所属群。
        group: Id,
        /// 同群来源消息。
        source: Id,
        /// 明确任务正文。
        title: String,
        /// 明确验收条件。
        acceptance: String,
        /// 任务硬预算。
        budget: crate::TaskBudget,
        /// 已有Task依赖。
        dependencies: Vec<Id>,
        /// 显式执行者，留空时保持未分配。
        assignee: Option<Id>,
        /// 明确独立审查者，留空沿原人工或自动审查选择。
        reviewer: Option<Id>,
        /// 是否明确开始；未分配时必须为false。
        start: bool,
    },
    /// 沿原Task状态机控制已关联任务。
    ControlTask {
        /// 所属群。
        group: Id,
        /// 唯一Task身份。
        task: Id,
        /// 当前Task修订。
        revision: u64,
        /// 明确控制动作。
        operation: TaskOperation,
    },
    /// 创建协作组。
    Create {
        /// 组名。
        name: String,
        /// 协调者。
        coordinator: Id,
        /// 显式成员。
        members: Vec<Id>,
        /// 传播预算。
        budget: Budget,
    },
    /// 比较群修订后修改群名称。
    Rename {
        /// 目标群身份，重命名后保持原值。
        group: Id,
        /// 预期群修订。
        revision: u64,
        /// 新群名，沿创建群的名称约束。
        name: String,
    },
    /// 添加或替换成员来源及资格。
    UpsertMember {
        /// 目标组。
        group: Id,
        /// 预期修订。
        revision: u64,
        /// 完整成员值。
        member: Member,
    },
    /// 移除成员。
    RemoveMember {
        /// 目标组。
        group: Id,
        /// 预期修订。
        revision: u64,
        /// 成员身份。
        agent: Id,
    },
    /// 替换按角色自动参与的规则。
    SetAutomaticRoles {
        /// 目标组。
        group: Id,
        /// 预期修订。
        revision: u64,
        /// 角色名称及其字面兴趣词。
        rules: Vec<AutomaticRule>,
    },
    /// 设置具名成员集合。
    SetMemberGroup {
        /// 目标组。
        group: Id,
        /// 预期修订。
        revision: u64,
        /// 集合名称。
        name: String,
        /// 有效成员身份。
        agents: Vec<Id>,
    },
    /// 修改暂停状态。
    Pause {
        /// 目标组。
        group: Id,
        /// 预期修订。
        revision: u64,
        /// 新暂停状态。
        paused: bool,
    },
    /// 发布消息。
    Post {
        /// 目标组。
        group: Id,
        /// 正文。
        text: String,
        /// 附件。
        blocks: Vec<ContentBlock>,
        /// 显式提及对象。
        mentions: Vec<Mention>,
        /// 同组回复目标。
        reply_to: Option<Id>,
    },
    /// 按接受顺序读取群历史。
    Read {
        /// 目标组。
        group: Id,
        /// 排他游标。
        after: Option<Id>,
        /// 页大小。
        limit: usize,
    },
    /// 确认处理消息，实际事实由宿主记录。
    Acknowledge {
        /// 目标组。
        group: Id,
        /// 消息身份。
        message: Id,
    },
    /// 管理员显式把受阻投递重试到接收者当前会话。
    Retry {
        /// 原组身份。
        group: Id,
        /// 原消息身份。
        message: Id,
        /// 原接收者身份。
        agent: Id,
    },
}

/// 群只持有Task关联，运行和审查状态始终从原Task目录读取。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.task_link", version = 1)]
pub struct TaskLink {
    /// 指定的独立审查者，任务执行者与其身份须不同。
    #[serde(default)]
    pub reviewer: Option<Id>,
    /// 所属群。
    pub group: Id,
    /// 唯一任务。
    pub task: Id,
    /// 原群消息。
    pub source: Id,
    /// 创建时的真实来源。
    pub author: Principal,
}

/// 原消息的结构化路由事实，来源由实际受管调用签发。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.routing_decision", version = 1)]
pub struct RoutingDecision {
    /// 本消息提交前的路由修订。
    pub routing_revision: u64,
    /// 所属群。
    pub group: Id,
    /// 原消息。
    pub message: Id,
    /// 实际协调者运行或可信用户。
    pub source: Principal,
    /// 提交时验证的群修订。
    pub revision: u64,
    /// 本次新增的接收者，稳定投递记录归原消息。
    pub recipients: Vec<Id>,
    /// 实际接受时间。
    pub created_ms: u64,
}

/// 显式管理动作复用Task原有修订与租约控制。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.task_operation", version = 1)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum TaskOperation {
    /// 分配但等待显式开始。
    Assign {
        /// 有效群成员。
        agent: Id,
    },
    /// 开始已分配任务。
    Start,
    /// 暂停并等待真实排空。
    Pause,
    /// 恢复已暂停任务。
    Resume,
    /// 取消任务及子任务。
    Cancel,
    /// 人工验收，由可信用户入口执行。
    Accept,
}

/// 保留机器字段的领域错误。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
    Eq,
)]
#[component_value(name = "agent.collaboration.failure", version = 1)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Failure {
    /// 组不存在。
    UnknownGroup {
        /// 请求组身份。
        group: Id,
    },
    /// 成员缺失或当前来源失效。
    UnknownMember {
        /// 请求成员身份。
        agent: Id,
    },
    /// 具名成员集合缺失。
    UnknownMemberGroup {
        /// 请求集合名。
        name: String,
    },
    /// 来源当前没有操作资格。
    PermissionDenied {
        /// 请求组身份。
        group: Id,
    },
    /// 比较交换修订冲突。
    Conflict {
        /// 请求修订。
        expected: u64,
        /// 当前修订。
        actual: u64,
    },
    /// 领域值非法。
    Invalid {
        /// 具体原因。
        message: String,
    },
    /// 消息缺失或属于其他组。
    UnknownMessage {
        /// 请求消息身份。
        message: Id,
    },
    /// 根消息的传播预算耗尽。
    BudgetExceeded {
        /// 传播根身份。
        root: Id,
    },
    /// 组已暂停传播。
    Paused {
        /// 请求组身份。
        group: Id,
    },
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownGroup { group } => write!(f, "未知群组 {group}"),
            Self::UnknownMember { agent } => write!(f, "未知成员 {agent}"),
            Self::UnknownMemberGroup { name } => {
                write!(f, "未知成员集合 {name}")
            }
            Self::PermissionDenied { group } => {
                write!(f, "缺少群组 {group} 的操作资格")
            }
            Self::Conflict { expected, actual } => {
                write!(f, "修订冲突：请求 {expected}，当前 {actual}")
            }
            Self::Invalid { message } => f.write_str(message),
            Self::UnknownMessage { message } => {
                write!(f, "未知群消息 {message}")
            }
            Self::BudgetExceeded { root } => {
                write!(f, "根消息 {root} 的传播预算耗尽")
            }
            Self::Paused { group } => write!(f, "群组 {group} 已暂停"),
        }
    }
}
impl std::error::Error for Failure {}

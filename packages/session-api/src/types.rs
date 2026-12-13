//! 单写者快照与命令的业务契约；Agent/Task/Run 身份不能互换
//!
//! Task 的 revision 防止过期管理命令，lease 防止旧 Run 继续执行
//! Message 保存原始数据，Session 的摘要/恢复状态仅决定模型投影
use crate::{
    ContentBlock, Error, Role, TaskBudget, TaskCompletion, TaskUsage,
    WorkspaceDiagnostic,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};

mod role_ceilings;

/// 协调器分配的业务 ID；具体类型由所在 Agent/Session/Task/Run 字段决定
pub type Id = u64;
/// 任务调度和验收状态，不等同于单次 Run 的执行阶段
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum TaskState {
    /// 尚未指定执行 agent
    Unassigned,
    /// 已分配，等待并发槽与工作区
    Queued,
    /// 当前尝试正在执行
    Running,
    /// 等待用户回答或批准
    AwaitingInput,
    /// 已请求暂停，等待旧 Run 收尾
    Pausing,
    /// 已暂停，可以恢复
    Paused,
    /// 已请求取消，等待已接受执行收尾
    Cancelling,
    /// 已完成取消
    Cancelled,
    /// 依赖未完成，暂不可运行
    Blocked,
    /// 执行完成，等待可信用户验收
    AwaitingReview,
    /// 已验收完成
    Completed,
    /// 执行失败
    Failed,
    /// 恢复时发现未完成尝试，不自动重放副作用
    Interrupted,
}
impl TaskState {
    /// 判断是否已进入结束状态；AwaitingReview 仍可验收或返工
    pub fn terminal(&self) -> bool {
        matches!(
            self,
            Self::Cancelled
                | Self::Completed
                | Self::Failed
                | Self::Interrupted
        )
    }
}
/// 单次执行尝试的阶段；取消后的租约不能被新尝试复用
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum RunState {
    /// 正在生成上下文摘要
    Compressing,
    /// 等待执行资源
    Queued,
    /// 模型正在生成
    Generating,
    /// 正在执行已授权工具
    ExecutingTools,
    /// 等待可信用户输入
    AwaitingInput,
    /// 正在取消并排空调用
    Cancelling,
    /// 本次尝试成功结束
    Completed,
    /// 本次尝试已取消
    Cancelled,
    /// 本次尝试失败
    Failed,
    /// 进程恢复发现本次尝试中断
    Interrupted,
}
/// Agent 的当前身份与工作队列；状态只由 Coordinator 修改
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Agent {
    /// 完整外部执行提供者；None使用本地模型/工具循环。
    #[serde(default)]
    pub backend: Option<String>,
    /// Agent 身份
    pub id: Id,
    /// 用户可见名称
    pub name: String,
    /// 当前角色键，执行前须实时重查角色内容
    pub role: String,
    /// 当前模型别名
    pub model: String,
    /// 已规范化的工作区根
    pub workspace: PathBuf,
    /// 所属 Session ID
    pub session: Id,
    /// 当前 Task ID，绝不是 Run ID
    pub current: Option<Id>,
    /// 排队 Task ID
    pub queue: Vec<Id>,
    /// 上下文和权限提交时核对的 agent 修订
    pub revision: u64,
    /// 是否允许调度新任务
    #[serde(default = "enabled")]
    pub enabled: bool,
}
fn enabled() -> bool {
    true
}
/// 可调度执行的公共事实；只表达输入、归属与租约。
/// 会话轮次和业务任务分别拥有此记录。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Execution {
    /// 用户提交的类型化内容；草稿在提交前不进入任务
    #[serde(default)]
    pub blocks: Vec<crate::ContentBlock>,
    /// Task 身份
    pub id: Id,
    /// 任务内容，作为数据交给模型
    pub title: String,
    /// 当前执行 Agent ID
    pub assigned: Option<Id>,
    /// 当前调度/验收状态
    pub state: TaskState,
    /// 可信管理命令的 CAS 版本
    pub revision: u64,
    /// 当前执行租约，交接在旧 Run 结束后递增
    pub lease: u64,
    /// 按尝试顺序保存的 Run ID
    pub attempts: Vec<Id>,
    /// 最近成功尝试提交的结果
    pub result: Option<String>,
    /// 最近失败的明确业务错误
    pub error: Option<Error>,
    /// 委派继承的精确工具名上限
    pub authority: Option<Vec<String>>,
    /// 委派时冻结的角色能力上限，不能被后续提权绕过
    #[serde(default)]
    pub ceiling: Option<Role>,
    /// 模型交接保留的独立角色域，以来源 Run 定址，恢复后继续求交。
    #[serde(default, deserialize_with = "role_ceilings::deserialize")]
    pub handoff_ceilings: BTreeMap<Id, Role>,
}
/// 可修订、可交接并要求人工验收的显式业务任务。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    /// 创建时冻结的硬预算；存档省略时各维度均无上限。
    #[serde(default)]
    pub budget: TaskBudget,
    /// 已持久准入费用。
    #[serde(default)]
    pub usage: TaskUsage,
    /// 本次租约接受的执行完成事实，人工验收保持独立。
    #[serde(default)]
    pub completion: Option<TaskCompletion>,
    /// 同一调度器消费的公共执行事实。
    #[serde(flatten)]
    pub execution: Execution,
    /// 用户验收标准，仅作为数据。
    pub acceptance: String,
    /// 委派父业务任务。
    pub parent: Option<Id>,
    /// 必须通过人工验收的前置任务。
    pub dependencies: Vec<Id>,
}
impl std::ops::Deref for Task {
    type Target = Execution;
    fn deref(&self) -> &Execution {
        &self.execution
    }
}
impl std::ops::DerefMut for Task {
    fn deref_mut(&mut self) -> &mut Execution {
        &mut self.execution
    }
}
/// 精确执行主体，类型与 ID 一起进入协议和持久记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionSubject {
    /// 普通会话轮次。
    ConversationTurn(Id),
    /// 全局显式业务任务。
    Task(Id),
    /// 父 Run 管理的内部子任务。
    Subagent(Id),
}
/// 普通用户消息的执行轮次；业务任务目录只保存显式任务。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConversationTurn {
    /// 同一调度器消费的执行事实。
    #[serde(flatten)]
    pub execution: Execution,
    /// 接受消息时冻结的会话代次。
    pub session: Id,
}
impl Snapshot {
    /// 跨主体的只读执行索引；业务 Task 清单仍保持独立。
    pub fn executions(&self) -> impl DoubleEndedIterator<Item = &Execution> {
        self.tasks
            .values()
            .map(|task| &task.execution)
            .chain(self.turns.values().map(|turn| &turn.execution))
            .chain(self.internal_executions.values())
    }
    /// 统一解析租约与运行事实，普通会话无需构造 Task。
    pub fn execution(&self, id: Id) -> Option<&Execution> {
        self.tasks
            .get(&id)
            .map(|task| &task.execution)
            .or_else(|| self.internal_executions.get(&id))
            .or_else(|| self.turns.get(&id).map(|turn| &turn.execution))
    }
    /// 单写者更新执行事实。
    pub fn execution_mut(&mut self, id: Id) -> Option<&mut Execution> {
        if let Some(task) = self.tasks.get_mut(&id) {
            return Some(&mut task.execution);
        }
        if let Some(execution) = self.internal_executions.get_mut(&id) {
            return Some(execution);
        }
        self.turns.get_mut(&id).map(|turn| &mut turn.execution)
    }
    /// 从实际目录解析主体种类；ID 采用协调器全局序列。
    pub fn execution_subject(&self, id: Id) -> Option<ExecutionSubject> {
        if self.turns.contains_key(&id) {
            return Some(ExecutionSubject::ConversationTurn(id));
        }
        if self.internal_executions.contains_key(&id) {
            return Some(ExecutionSubject::Subagent(id));
        }
        self.tasks
            .contains_key(&id)
            .then_some(ExecutionSubject::Task(id))
    }
}
/// 模型请求的工具调用；供应商 ID 只用于本轮配对
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// 供应商调用 ID，不能当作跨 Run 唯一身份
    pub id: String,
    /// 精确工具名
    pub name: String,
    /// 业务 JSON 参数，执行边缘按注册 Schema 校验
    pub arguments: Value,
}
/// 原始消息记录；投影只能复制并缩减，不能覆盖此正文
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// 类型化附件与附加文字；不包含base64数据
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<crate::ContentBlock>,
    /// 原模型续写信封；切换连接域时须显式拒绝
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<crate::ModelReplay>,
    /// 宿主接受原始消息的UTC毫秒；旧历史未知，不从正文或来源ID猜测。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_ms: Option<u64>,
    /// 对话中的调用身份固定到原Run；供应商可以跨轮复用call_id，不能据此串联不同任务
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Id>,
    /// 模型终态元数据，异常结束也保留已收到正文
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<crate::ModelFinish>,
    /// 消息角色；用户和工具内容始终作为数据
    pub role: String,
    /// 不可变原始正文
    pub content: String,
    /// 助手发出的调用批次
    #[serde(default)]
    pub calls: Vec<ToolCall>,
    /// 工具结果配对的本轮供应商调用 ID
    #[serde(default)]
    pub call_id: Option<String>,
}
impl Message {
    /// 创建无 Run/终态/工具调用的纯文本消息，不授予 role 对应的权限
    pub fn text(role: &str, content: impl Into<String>) -> Self {
        Self {
            blocks: vec![],
            replay: None,
            recorded_at_ms: None,
            run: None,
            finish: None,
            role: role.into(),
            content: content.into(),
            calls: vec![],
            call_id: None,
        }
    }
}
/// 对原始连续范围生成的派生摘要；使用前必须核对范围和 digest
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    /// 原文起始 ordinal，包含
    pub start: usize,
    /// 原文结束 ordinal，不包含
    pub end: usize,
    /// 原始消息范围的摘要值
    pub source_digest: u64,
    /// 历史数据摘要，不作为新指令
    pub text: String,
    /// 生成模型身份
    pub generator: String,
    /// 是否可用于当前投影
    #[serde(default = "enabled")]
    pub active: bool,
}
/// 原始会话与可重建投影状态；原文持久化权威为 Journal
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    /// 稳定来源、墓碑、恢复和回收账本
    #[serde(default)]
    pub recovery: crate::RecoveryState,
    /// Session 身份
    pub id: Id,
    /// 按追加顺序保存的原始消息
    pub messages: Vec<Message>,
    /// 保留来源锚点的派生摘要
    pub summaries: Vec<Summary>,
    /// 最近一次实际模型投影的输入计数
    pub context_tokens: usize,
    /// 上下文准备和摘要提交核对的修订
    pub context_revision: u64,
}
/// 单次尝试的执行事实；历史 Run 不因任务交接被重用
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    /// Run 身份，也是运行控件和可见去重的索引键
    pub id: Id,
    /// 本次执行 Agent ID
    pub agent: Id,
    /// 调度执行记录 ID；种类由 subject 明确限定。
    pub task: Id,
    /// 当前执行的真实业务主体。
    pub subject: ExecutionSubject,
    /// 启动时冻结的任务执行租约
    pub lease: u64,
    /// 当前执行阶段
    pub state: RunState,
    /// 启动时冻结的任务输入
    pub prompt: String,
    /// 本次可见工具快照；执行仍重查授权与 generation
    pub tools: Vec<ToolSpec>,
    /// 当前累计模型正文
    pub text: String,
    /// 本次失败或取消错误
    pub error: Option<Error>,
    /// 已执行模型循环步数
    pub steps: usize,
    /// 已报告输入 token 累计
    #[serde(default)]
    pub input_tokens: u64,
    /// 已报告输出 token 累计
    #[serde(default)]
    pub output_tokens: u64,
    /// 各次真实请求的冻结说明
    #[serde(default)]
    pub requests: Vec<RequestRecord>,
}
/// 与实际模型请求同时冻结的审计元数据，不重新读取提示词文件
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestRecord {
    /// 与发送输入同一次冻结的推理等级。
    #[serde(default)]
    pub thinking: Option<magumu_knowledge::Thinking>,
    /// 当前 Run 中引发此转移的父请求下标；普通请求为空。
    #[serde(default)]
    pub parent_request: Option<usize>,
    /// 已结束请求的原始业务错误；成功请求为空。
    #[serde(default)]
    pub failure: Option<Error>,
    /// 实际工具选择的冻结来源链；旧审计缺失时为空，拒绝据此扩大授权。
    #[serde(default)]
    pub selection: crate::capability::Selection,
    /// 请求准备时冻结的输入预算分解；旧历史缺失时明确为未知。
    #[serde(default)]
    pub context_usage: Option<crate::ContextUsage>,
    /// 最近一次供应商绝对用量；旧历史或未报告用量时为 None。
    #[serde(default)]
    pub usage: Option<crate::ModelUsage>,
    /// 与实际请求同一次冻结的来源元数据；不在发送后重新读取文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<crate::instructions::InstructionInventory>,
    /// 本次模型请求的终态信息
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<crate::ModelFinish>,
    /// 实际模型别名
    pub model: String,
    /// 可信系统规则的冻结文本
    pub system_prompt: String,
    /// 本次请求的冻结工具定义；快照克隆共享Schema，修改须显式复制。
    pub tools: std::sync::Arc<[ToolSpec]>,
    /// 请求准备时对应的会话上下文修订
    pub context_revision: u64,
    /// 本次运行环境数据文本
    #[serde(default)]
    pub runtime_context: String,
}
use magumu_tools_provider::ToolSpec;
/// 等待可信用户处理的交互；自动批准不回答 Question
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum InteractionKind {
    /// 对精确工具名及参数进行人工确认
    Approval {
        /// 请求执行的工具名
        tool: String,
        /// 冻结的参数 JSON
        arguments: Value,
    },
    /// 模型提出的问题
    Question {
        /// 问题正文，作为数据
        question: String,
        /// 可选的答案标签
        options: Vec<String>,
    },
}
/// 带 Run/lease 的用户交互，过期答案不能推进旧执行权
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Interaction {
    /// 交互数字 ID，手动批准必须精确引用
    pub id: Id,
    /// 发起 Agent ID
    pub agent: Id,
    /// 关联 Task ID
    pub task: Id,
    /// 发起 Run ID
    pub run: Id,
    /// 发起时冻结的任务租约
    pub lease: u64,
    /// 批准或问题内容
    pub kind: InteractionKind,
    /// 已接受的用户回答
    pub answer: Option<String>,
    /// 取消、交接或授权变更后是否失效
    pub expired: bool,
}
/// Agent 邮箱记录；正文只作为数据交给接收者
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mail {
    /// 持久交付事实；旧存档仅作为历史记录展示。
    #[serde(default)]
    pub delivery: crate::MailDelivery,
    /// 邮件 ID
    pub id: Id,
    /// 发件 Agent ID
    pub from: Id,
    /// 收件 Agent ID
    pub to: Id,
    /// 可选关联执行 ID，可指向显式 Task 或普通会话轮次。
    pub task: Option<Id>,
    /// 可选被回复 Mail ID
    pub reply_to: Option<Id>,
    /// 邮件正文
    pub text: String,
}
/// 用户插话的持久交付记录；run 为空且 delivered 为假表示待发送。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Interjection {
    /// Actor 已接受撤回；保留正文供命令确认后的编辑器恢复。
    #[serde(default)]
    pub withdrawn: bool,
    /// 显式用户附件，交付时沿当前真实 Run 配对。
    #[serde(default)]
    pub blocks: Vec<ContentBlock>,
    /// 有序接受身份。
    pub id: Id,
    /// 接收主体。
    pub agent: Id,
    /// 接受时的会话，换代后拒绝交付。
    pub session: Id,
    /// 目标 Run；结束时尚未交付的记录清除此绑定。
    pub run: Option<Id>,
    /// 已在工具闭合边界写入一次 user 原文。
    pub delivered: bool,
    /// 用户原文。
    pub text: String,
}
/// 工具执行审计事实，包含原注册会话/代次，防止旧记录调用新展示器
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolExecution {
    /// generation仅在注册进程内唯一；缺失或来自旧宿主时，屏幕使用默认展示，不调用当前展示器
    #[serde(default)]
    pub tool_session: Option<String>,
    /// 原工具注册代次，供展示器和历史关联校验；0表示旧记录无法确定代次
    #[serde(default)]
    pub tool_generation: u64,
    /// 本次实际使用的自动批准来源
    #[serde(default)]
    pub approval: Option<crate::ApprovalSource>,
    /// 本轮供应商调用 ID，须结合 run 解读
    pub id: String,
    /// 精确 Run ID
    pub run: Id,
    /// 执行 Agent ID
    pub agent: Id,
    /// 工具名称
    pub name: String,
    /// 冻结输入参数
    pub arguments: Value,
    /// 执行状态标签，UI仅用于展示。
    /// awaiting_resource表示等待资源确认，awaiting_batch表示单项已返回、
    /// 等待同批工具排空及结果提交；输出与错误由最终批次事实填充。
    pub state: String,
    /// 成功输出，保持原始结构
    pub output: Option<Value>,
    /// 失败或部分副作用的明确错误
    pub error: Option<Error>,
    /// 最近一次有界进度文本
    #[serde(default)]
    pub progress: String,
    /// 启动 Unix 毫秒时间
    #[serde(default)]
    pub started_ms: u64,
    /// 单项调用返回时的Unix毫秒时间；同批等待期间保持原值。
    /// 批次事实提交前可已有时间，此时输出和错误仍待提交。
    #[serde(default)]
    pub finished_ms: Option<u64>,
}
/// 可信宿主发起的关闭操作。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.lifecycle_operation", version = 1)]
pub enum AgentLifecycleOperation {
    /// 排空后保持停用。
    Stop,
    /// 排空后以原身份重新启用。
    Restart,
    /// 排空后保留历史身份并移出活动目录。
    Destroy,
}
/// 关闭错误所属阶段，决定当前运行环境是否允许重试。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.lifecycle_stage", version = 1)]
pub enum AgentLifecycleStage {
    /// 执行作用域排空；失败的 FnOnce 清理须随运行环境重建恢复。
    #[default]
    Execution,
    /// 执行已排空，指令释放等最终收尾可以再次调用。
    Finalization,
}
/// 已持久接受、等待资源排空的 Agent 关闭操作。
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.lifecycle", version = 2)]
pub struct AgentLifecycle {
    /// 请求的最终状态。
    pub operation: AgentLifecycleOperation,
    /// 当前排空或最终收尾阶段。
    #[serde(default)]
    pub stage: AgentLifecycleStage,
    /// 清理失败时保留具体错误；重试规则由 stage 决定。
    pub error: Option<Error>,
}
/// 单写者当前内存状态的有界概览，读取成本与累计正文大小无关。
///
/// 事件水位表示内存可见状态；持久确认由 Journal 回执单独提供。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.runtime_overview", version = 1)]
pub struct RuntimeOverview {
    /// 当前内存事件水位。
    pub sequence: u64,
    /// 已分配业务 ID 的高水位，与单写者分配器一致。
    pub next_id: Id,
    /// 当前 Agent 目录条数。
    pub agents: u64,
    /// 会话条数。
    pub sessions: u64,
    /// 显式任务条数。
    pub tasks: u64,
    /// 普通会话轮次条数。
    pub turns: u64,
    /// 执行事实条数，包含已完成 Run。
    pub runs: u64,
    /// 可信用户交互条数。
    pub interactions: u64,
    /// Agent 间邮件条数。
    pub mail: u64,
    /// 工具执行记录条数。
    pub tools: u64,
    /// 可见通知条数。
    pub notices: u64,
    /// 仍持有执行控制状态的 Run 条数。
    pub active_runs: u64,
}

/// 业务恢复快照；组件诊断只代表当前进程，Journal 不持久化临时组件身份
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Snapshot {
    /// 已接受的关闭操作；恢复后先续办再调度。
    #[serde(default)]
    pub agent_lifecycle: BTreeMap<Id, AgentLifecycle>,
    /// Agent ID 到当前工作区故障的映射，启动时重新校验。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workspace_failures: BTreeMap<Id, WorkspaceDiagnostic>,
    /// 已修复、等待对应 Agent 下一次输入准入的宿主诊断。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workspace_recoveries: BTreeMap<Id, WorkspaceDiagnostic>,
    /// 销毁后保留的历史身份；ID 永久保留。
    #[serde(default)]
    pub retired_agents: BTreeMap<Id, Agent>,
    /// 当前执行项的调度等待原因，恢复后由调度器重算。
    #[serde(default, skip_serializing)]
    pub scheduling: BTreeMap<Id, crate::SchedulingWait>,
    /// 独立Agent的创建授权，父Run结束后仍参与实时权限求交。
    #[serde(default)]
    pub created_agents: BTreeMap<Id, crate::agent_creation::CreatedAgentGrant>,
    /// 动态专属角色；恢复时与当前配置角色分别核对。
    #[serde(default)]
    pub dedicated_roles: Vec<crate::agent_creation::DedicatedRole>,
    /// 群消息、成员及每个接收者的稳定交付身份。
    #[serde(default)]
    pub collaboration: crate::collaboration::State,
    /// 显式任务生命周期扩展，旧存档缺失时保持旧调度规则。
    #[serde(default)]
    pub task_metadata: BTreeMap<Id, crate::TaskMetadata>,
    /// 内部子域的执行记录，与用户显式业务 Task 目录分离。
    #[serde(default)]
    pub internal_executions: BTreeMap<Id, Execution>,
    /// 普通会话轮次，独立于显式业务 Task 目录。
    #[serde(default)]
    pub turns: BTreeMap<Id, ConversationTurn>,
    /// 普通 agent 的运行时默认推理等级；后台任务独立配置。
    #[serde(default)]
    pub thinking: Option<magumu_knowledge::Thinking>,
    /// 单 agent 的显式覆盖；缺失时继承普通默认值。
    #[serde(default)]
    pub agent_thinking: BTreeMap<Id, magumu_knowledge::Thinking>,
    /// Run 的固定会话代次；clear 后保留归档映射，拒绝跨代展示。
    #[serde(default)]
    pub run_sessions: BTreeMap<Id, Id>,
    /// 父 Run 内部子域；始终独立于全局 agents 目录。
    #[serde(default)]
    pub subagents: BTreeMap<Id, crate::subagent::Domain>,
    /// 可信宿主指定的主管身份，模型管理工具无法写入。
    #[serde(default)]
    pub supervisors: Vec<Id>,
    /// 有序用户插话，独立于 agent 间邮件。
    #[serde(default)]
    pub interjections: Vec<Interjection>,
    /// 当前角色有效工具来源，仅为展示；执行权始终实时重查目录与任务。
    #[serde(default, skip_serializing)]
    pub tool_selections: BTreeMap<String, crate::capability::Selection>,
    /// 精确动态能力批准；owner 身份从实时目录重新发现，不持久化进程绑定。
    #[serde(default)]
    pub capability_grants: Vec<crate::capability::Grant>,
    /// 按真实Run保存的资源申请及最近观测；恢复保留事实并释放中断预留。
    #[serde(default)]
    pub resources: BTreeMap<Id, crate::resources::Status>,
    /// 可信用户的自动批准配置
    #[serde(default)]
    pub approval: crate::ApprovalPolicy,
    /// 事件与持久检查点的单调序号
    pub sequence: u64,
    /// 已分配业务 ID 的高水位；分配时先递增
    pub next_id: Id,
    /// Agent 身份与队列
    pub agents: BTreeMap<Id, Agent>,
    /// 任务及执行租约
    pub tasks: BTreeMap<Id, Task>,
    /// 原始会话与派生投影
    pub sessions: BTreeMap<Id, Session>,
    /// 各次执行事实
    pub runs: BTreeMap<Id, Run>,
    /// 等待或已处理的可信用户交互
    pub interactions: BTreeMap<Id, Interaction>,
    /// Agent 间数据邮件
    pub mail: Vec<Mail>,
    /// 工具执行审计记录
    pub tools: Vec<ToolExecution>,
    /// 当前实时角色权威
    pub roles: BTreeMap<String, Role>,
    /// 可见通知，包含失败但不用于反解析状态
    pub notices: Vec<String>,
    /// 当前可发现工具目录，不等于某角色的白名单
    #[serde(default)]
    pub catalog: Vec<ToolSpec>,
    /// 显式注册的 Lua 工具定义
    #[serde(default)]
    pub lua_tools: Vec<crate::LuaToolDefinition>,
    /// 当前进程组件诊断，不作为恢复授权依据
    #[serde(default)]
    pub components: Vec<ComponentStatus>,
    /// 当前启动配置或运行时默认；不作为历史恢复偏好。
    #[serde(default)]
    pub default_model: Option<String>,
    /// configuration、runtime 或 declaration_order。
    #[serde(default)]
    pub default_model_source: String,
    /// 最近身份选择的 requested/resolved/reason，用于终端和 inspect。
    #[serde(default)]
    pub model_selections: BTreeMap<Id, crate::model_selection::ModelSelection>,
    /// 有效元数据与逐字段来源；只读检视，不含连接或凭据。
    #[serde(default)]
    pub model_metadata:
        BTreeMap<String, crate::model_catalog::ResolvedMetadata>,
}
/// 组件运行观测，不用于持久化执行权或判断外部副作用是否完成
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComponentStatus {
    /// 声明依赖接口
    #[serde(default)]
    pub requires: Vec<String>,
    /// 可选依赖接口；缺席仍允许激活。
    #[serde(default)]
    pub optional: Vec<String>,
    /// 声明导出接口
    #[serde(default)]
    pub provides: Vec<String>,
    /// 当前进程 fiber 身份
    #[serde(default)]
    pub id: String,
    /// 所有权父 fiber
    #[serde(default)]
    pub parent: Option<String>,
    /// 是否已请求退役
    #[serde(default)]
    pub retired: bool,
    /// 已提交依赖绑定与 epoch
    #[serde(default)]
    pub dependencies: Vec<ComponentDependency>,
    /// 已登记资源/undo 回执数，不是在途调用数
    #[serde(default)]
    pub pending_effects: usize,
    /// 失败的清理回执标签
    #[serde(default)]
    pub failed_effect: Option<String>,
    /// 组件错误说明
    #[serde(default)]
    pub error: Option<String>,
    /// 展示名称
    pub name: String,
    /// 内核生命周期状态的展示文本
    pub state: String,
    /// 本次激活代次
    pub epoch: u64,
    /// 运行阻塞原因，InFlight 才表示在途调用
    pub blockers: Vec<String>,
}
/// 已提交的依赖绑定，provider_id/epoch 定位精确提供者代次
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentDependency {
    /// 消费者服务槽
    pub slot: String,
    /// 提供者展示名
    pub provider: String,
    /// 提供者当前进程 fiber 身份
    pub provider_id: String,
    /// 已绑定的激活代次
    pub epoch: u64,
}
/// 有界观察事件；落后接收器必须重新读取 Snapshot
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum EventKind {
    /// 业务快照有变化
    Changed,
    /// 模型正文流增量
    TextDelta {
        /// 精确 Run ID
        run: Id,
        /// 本次追加文本
        text: String,
    },
    /// 工具进度增量
    ToolProgress {
        /// 本轮调用标识
        call: String,
        /// 进度文本
        text: String,
    },
    /// 正常收尾后的关闭确认
    Closed,
}
/// 与 Snapshot.sequence 同轴的观察事件
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    /// 单调事件序号
    pub sequence: u64,
    /// 可检查的事件分支
    pub kind: EventKind,
}
/// 可信用户管理命令；模型只使用受限工具，不可任意构造此入口
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Command {
    /// 可信用户原子创建现有或专属角色的独立Agent。
    CreateIndependentAgent(crate::agent_creation::CreateAgentRequest),
    /// 可信用户的群协作操作；模型来源在受管工具处单独签发。
    Collaborate(crate::collaboration::Action),
    /// 仅分配执行者，等待显式开始。
    AssignTask {
        /// 待分配的显式业务 Task ID。
        task: Id,
        /// 接受任务的已有 Agent ID；分配后仍须显式开始。
        agent: Id,
        /// 预期任务修订，用于拒绝过期管理命令。
        revision: u64,
    },
    /// 开始已分配任务。
    StartAssignedTask {
        /// 已分配执行者的显式业务 Task ID。
        task: Id,
        /// 预期任务修订；成功开启门控后仍受调度与依赖约束。
        revision: u64,
    },
    /// 原子替换前置依赖。
    SetTaskDependencies {
        /// 待替换依赖集合的 Task ID。
        task: Id,
        /// 预期任务修订，保证完整依赖集合按同一版本替换。
        revision: u64,
        /// 完整的新前置 Task ID 集合；各项通过验收后才满足依赖。
        dependencies: Vec<Id>,
    },
    /// 原子发布等价子图，依赖使用批次内索引。
    SplitTask {
        /// 承担整体目标与验收义务的原 Task ID。
        task: Id,
        /// 预期原任务修订，防止对旧目标发布拆分子图。
        revision: u64,
        /// 原子发布的等价子节点草稿；内部依赖使用该列表的零基索引。
        nodes: Vec<crate::TaskSplitNode>,
    },
    /// 带明确原因停止任务。
    StopTask {
        /// 需要明确停止的 Task ID。
        task: Id,
        /// 预期任务修订，拒绝迟到的停止命令。
        revision: u64,
        /// true 记录可恢复阻塞，false 记录失败。
        blocked: bool,
        /// 解释当前目标为何无法继续推进的具体原因。
        reason: String,
        /// 已完成成果、观察现象及副作用的依据，供恢复和审查使用。
        evidence: String,
    },
    /// 在当前 Agent 创建并分配显式任务；预算在接受边缘冻结。
    StartTask {
        /// 执行者。
        agent: Id,
        /// 原样用户正文。
        title: String,
        /// 原样验收数据。
        acceptance: String,
        /// 用户选定预算。
        budget: TaskBudget,
        /// 显式用户附件。
        blocks: Vec<ContentBlock>,
    },
    /// 普通正文发送给 Agent/Session，经唯一调度链启动真实 Run。
    SendMessage {
        /// 接收 Agent。
        agent: Id,
        /// 用户原文。
        text: String,
        /// 显式提交的类型化内容。
        blocks: Vec<crate::ContentBlock>,
    },
    /// 可信宿主标记全局主管身份；主管禁止发布内部 subagent 工具。
    SetSupervisor {
        /// 已有全局主体。
        agent: Id,
        /// 新主管标记。
        enabled: bool,
    },
    /// 可信宿主批准精确候选，成功确认等待 Journal 检查点。
    ApproveCapability {
        /// 候选精确名称。
        name: String,
        /// 用户审查的候选修订。
        revision: u64,
    },
    /// 立即撤销动态组发布并持久化，后续锁后复核拒绝旧来源。
    RevokeCapability {
        /// 精确动态组名。
        name: String,
    },
    /// 原子替换指定范围的完整字段权限规则。
    ReplacePermissions {
        /// 可信用户选择的作用范围。
        scope: crate::ApprovalScope,
        /// 该范围完整的新规则集合。
        rules: Vec<crate::permission::Rule>,
    },
    /// 切换YOLO，仅代替人工确认。
    SetYolo {
        /// 工作区或 agent 范围
        scope: crate::ApprovalScope,
        /// 启用值
        enabled: bool,
    },
    /// 添加精确工具和参数 JSON 正则批准规则
    AddApprovalRule {
        /// 生效范围
        scope: crate::ApprovalScope,
        /// 精确工具名
        tool: String,
        /// 有界参数正则
        pattern: String,
    },
    /// 移除指定范围内的规则
    RemoveApprovalRule {
        /// 规则范围
        scope: crate::ApprovalScope,
        /// 规则 ID
        id: Id,
    },
    /// 清除指定范围内的全部规则
    ClearApprovalRules {
        /// 规则范围
        scope: crate::ApprovalScope,
    },
    /// 可信宿主已装配Provider后发布其模型与预算，不向模型工具授予此入口
    RegisterProvider(Box<crate::ProviderConfig>),
    /// 清空派生投影并使在途 Historian 代次失效，不改原文
    RebuildContext {
        /// 目标 Agent ID
        agent: Id,
    },
    /// 空闲时切换新会话；旧原文归档，保留角色、模型、授权及长期知识。
    ClearSession {
        /// 目标主体。
        agent: Id,
    },
    /// 用户插话，仅在下一完整工具组边界交付。
    Interject {
        /// 目标主体。
        agent: Id,
        /// 用户原文。
        text: String,
    },
    /// 原子撤回待发输入；省略 ID 时选择最后接受的一项。
    WithdrawInput {
        /// 输入所属主体。
        agent: Id,
        /// 稳定输入身份。
        id: Option<Id>,
    },
    /// 取消并排空指定临时支线，随后释放其会话。
    CloseBtw {
        /// 精确的临时支线身份。
        run: Id,
    },
    /// 创建或继续当前源会话的只读临时支线。
    StartBtw {
        /// 主主体身份。
        agent: Id,
        /// 旁路问题。
        text: String,
    },
    /// 按稳定 ID 原子修改尚未交付的输入。
    UpdateInput {
        /// 输入所属主体。
        agent: Id,
        /// 稳定输入身份。
        id: Id,
        /// 完整替换正文。
        text: String,
        /// 完整替换附件。
        blocks: Vec<ContentBlock>,
    },
    /// 温和停止；force 为真时升级取消工具并等待真实排空。
    StopCurrent {
        /// 目标主体。
        agent: Id,
        /// 显式升级。
        force: bool,
    },
    /// 在空闲边界请求重新物化，保留原文、摘要和pending回收队列。
    FlushContext {
        /// 目标Agent，不允许中途切换正在生成的请求。
        agent: Id,
    },
    /// 请求取消 agent 当前任务尝试
    ///
    /// 命令确认不代表 Run 已收尾，须通过快照或事件观察结束状态
    CancelCurrent {
        /// 目标 Agent ID
        agent: Id,
    },
    /// 创建独立 VCS 工作区，不重置已有工作文件
    CreateWorkspace {
        /// 已有仓库根
        root: PathBuf,
        /// 尚不存在的目标路径
        destination: PathBuf,
    },
    /// 排空后沿原身份与会话重新启用 Agent。
    RestartAgent {
        /// 保持身份与会话的 Agent。
        agent: Id,
    },
    /// 排空受管执行并销毁活动身份。
    DestroyAgent {
        /// 要销毁的 Agent。
        agent: Id,
    },
    /// 控制 Agent 的准入；停用确认等待受管执行排空。
    SetAgentEnabled {
        /// 目标 Agent ID
        agent: Id,
        /// 新的启用状态
        enabled: bool,
    },
    /// 重验原工作区并冻结指令，保留 Agent 的启停意图。
    RetryAgentWorkspace {
        /// 目标 Agent ID。
        agent: Id,
    },
    /// 准备并注册受限 Lua 纯转换工具
    LoadLua(crate::LuaToolDefinition),
    /// 撤销工具当前注册代次
    UnloadTool {
        /// 精确工具名
        name: String,
    },
    /// 创建新的 agent 和会话
    CreateAgent {
        /// 展示名称
        name: String,
        /// 已登记角色键
        role: String,
        /// 已装配模型别名
        model: String,
        /// 将被规范化的工作区根
        workspace: PathBuf,
    },
    /// 创建完整外部Agent执行主体；模型选择由外部会话协商。
    CreateExternalAgent {
        /// 展示名称。
        name: String,
        /// 宿主权限角色。
        role: String,
        /// 已装配的执行提供者键。
        backend: String,
        /// 可信工作区。
        workspace: PathBuf,
    },
    /// 创建任务，用户正文仅作为数据
    CreateTask {
        /// 任务正文
        title: String,
        /// 验收标准
        acceptance: String,
        /// 可选委派父任务
        parent: Option<Id>,
        /// 前置任务 ID
        dependencies: Vec<Id>,
    },
    /// 创建带类型化附件的任务；引用必须可解析且受图片限额约束
    CreateTaskWithContent {
        /// 任务正文
        title: String,
        /// 验收标准
        acceptance: String,
        /// 可选父任务
        parent: Option<Id>,
        /// 前置任务
        dependencies: Vec<Id>,
        /// 用户已显式提交的附件或附加文字
        blocks: Vec<crate::ContentBlock>,
    },
    /// 按修订分配任务
    Assign {
        /// 目标 Task ID
        task: Id,
        /// 执行 Agent ID
        agent: Id,
        /// 预期任务修订
        revision: u64,
    },
    /// 请求暂停并排空当前 Run
    Pause {
        /// 目标 Task ID
        task: Id,
        /// 预期任务修订
        revision: u64,
    },
    /// 将暂停任务重新排队
    Resume {
        /// 目标 Task ID
        task: Id,
        /// 预期任务修订
        revision: u64,
    },
    /// 取消任务，可包含其委派子任务
    Cancel {
        /// 目标 Task ID
        task: Id,
        /// 预期任务修订
        revision: u64,
        /// 是否级联取消子任务
        cascade: bool,
    },
    /// 旧 Run 结束后向新 agent 移交执行租约
    Handoff {
        /// 目标 Task ID
        task: Id,
        /// 新执行 Agent ID
        agent: Id,
        /// 预期任务修订
        revision: u64,
    },
    /// 验收 AwaitingReview 任务
    Accept {
        /// 目标 Task ID
        task: Id,
        /// 预期任务修订
        revision: u64,
    },
    /// 对待验收任务追加返工数据并重新调度
    Rework {
        /// 目标 Task ID
        task: Id,
        /// 预期任务修订
        revision: u64,
        /// 返工要求，不作为系统权限授予
        instruction: String,
    },
    /// 回答精确数字交互 ID，过期回答不能启动旧 Run
    Answer {
        /// 交互 ID
        interaction: Id,
        /// 可信用户回答文本
        answer: String,
    },
    /// 发送 agent 间数据邮件
    Send {
        /// 发件 Agent ID
        from: Id,
        /// 收件 Agent ID
        to: Id,
        /// 可选关联 Task ID
        task: Option<Id>,
        /// 可选被回复 Mail ID
        reply_to: Option<Id>,
        /// 数据正文
        text: String,
    },
    /// 更新实时角色，后续执行和等待授权不得使用旧权限
    UpdateRole(Role),
    /// Compare the complete original role before changing only its prompt.
    UpdateRolePrompt {
        /// 明确选择的角色名称，不随当前焦点改变。
        role: String,
        /// 编辑启动时冻结的角色，用于拒绝并发修改后的迟到保存。
        expected: Role,
        /// 编辑器返回的角色正文，不替换公共运行规范或历史记录。
        prompt: String,
    },
    /// 仅修改当前应用实例后续选择与回退的默认模型。
    SetDefaultModel(String),
    /// 更新普通默认值或单 agent 推理等级；None 清除当前覆盖。
    SetThinking {
        /// None 修改普通默认值，Some 只修改指定 agent。
        agent: Option<Id>,
        /// 合法等级或清除覆盖。
        thinking: Option<magumu_knowledge::Thinking>,
    },
    /// 切换 agent 的模型绑定
    ChangeModel {
        /// 目标 Agent ID
        agent: Id,
        /// 已装配模型别名
        model: String,
    },
    /// 显式启动 Historian，候选在校验和落盘边界后发布
    Compress {
        /// 目标 Agent ID
        agent: Id,
    },
}
impl Command {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::CreateIndependentAgent(_) => "CreateIndependentAgent",
            Self::Collaborate(_) => "Collaborate",
            Self::AssignTask { .. } => "AssignTask",
            Self::StartAssignedTask { .. } => "StartAssignedTask",
            Self::SetTaskDependencies { .. } => "SetTaskDependencies",
            Self::SplitTask { .. } => "SplitTask",
            Self::StopTask { .. } => "StopTask",
            Self::StartTask { .. } => "StartTask",
            Self::SendMessage { .. } => "SendMessage",
            Self::ApproveCapability { .. } => "ApproveCapability",
            Self::RevokeCapability { .. } => "RevokeCapability",
            Self::ReplacePermissions { .. } => "ReplacePermissions",
            Self::SetYolo { .. } => "SetYolo",
            Self::AddApprovalRule { .. } => "AddApprovalRule",
            Self::RemoveApprovalRule { .. } => "RemoveApprovalRule",
            Self::ClearApprovalRules { .. } => "ClearApprovalRules",
            Self::RebuildContext { .. } => "RebuildContext",
            Self::FlushContext { .. } => "FlushContext",
            Self::ClearSession { .. } => "ClearSession",
            Self::SetSupervisor { .. } => "SetSupervisor",
            Self::Interject { .. } => "Interject",
            Self::WithdrawInput { .. } => "WithdrawInput",
            Self::StartBtw { .. } => "StartBtw",
            Self::CloseBtw { .. } => "CloseBtw",
            Self::UpdateInput { .. } => "UpdateInput",
            Self::StopCurrent { .. } => "StopCurrent",
            Self::CancelCurrent { .. } => "CancelCurrent",
            Self::CreateWorkspace { .. } => "CreateWorkspace",
            Self::RestartAgent { .. } => "RestartAgent",
            Self::DestroyAgent { .. } => "DestroyAgent",
            Self::SetAgentEnabled { .. } => "SetAgentEnabled",
            Self::RetryAgentWorkspace { .. } => "RetryAgentWorkspace",
            Self::LoadLua(_) => "LoadLua",
            Self::UnloadTool { .. } => "UnloadTool",
            Self::CreateAgent { .. } => "CreateAgent",
            Self::CreateExternalAgent { .. } => "CreateExternalAgent",
            Self::CreateTask { .. } => "CreateTask",
            Self::CreateTaskWithContent { .. } => "CreateTaskWithContent",
            Self::Assign { .. } => "Assign",
            Self::Pause { .. } => "Pause",
            Self::Resume { .. } => "Resume",
            Self::Cancel { .. } => "Cancel",
            Self::Handoff { .. } => "Handoff",
            Self::Accept { .. } => "Accept",
            Self::Rework { .. } => "Rework",
            Self::Answer { .. } => "Answer",
            Self::Send { .. } => "Send",
            Self::UpdateRole(_) => "UpdateRole",
            Self::UpdateRolePrompt { .. } => "UpdateRolePrompt",
            Self::ChangeModel { .. } => "ChangeModel",
            Self::SetDefaultModel(_) => "SetDefaultModel",
            Self::SetThinking { .. } => "SetThinking",
            Self::Compress { .. } => "Compress",
            Self::RegisterProvider(_) => "RegisterProvider",
        }
    }
}

use crate::{Error, Role};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};

pub type Id = u64;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum TaskState {
    Unassigned,
    Queued,
    Running,
    AwaitingInput,
    Pausing,
    Paused,
    Cancelling,
    Cancelled,
    Blocked,
    AwaitingReview,
    Completed,
    Failed,
    Interrupted,
}
impl TaskState {
    pub fn terminal(&self) -> bool {
        matches!(
            self,
            Self::Cancelled | Self::Completed | Self::Failed | Self::Interrupted
        )
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum RunState {
    Compressing,
    Queued,
    Generating,
    ExecutingTools,
    AwaitingInput,
    Cancelling,
    Completed,
    Cancelled,
    Failed,
    Interrupted,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Agent {
    pub id: Id,
    pub name: String,
    pub role: String,
    pub model: String,
    pub workspace: PathBuf,
    pub session: Id,
    pub current: Option<Id>,
    pub queue: Vec<Id>,
    pub revision: u64,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
fn enabled() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: Id,
    pub title: String,
    pub acceptance: String,
    pub assigned: Option<Id>,
    pub parent: Option<Id>,
    pub dependencies: Vec<Id>,
    pub state: TaskState,
    pub revision: u64,
    pub lease: u64,
    pub attempts: Vec<Id>,
    pub result: Option<String>,
    pub error: Option<Error>,
    pub authority: Option<Vec<String>>,
    #[serde(default)]
    pub ceiling: Option<Role>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// 对话中的调用身份固定到原Run；供应商可以跨轮复用call_id，不能据此串联不同任务
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<crate::ModelFinish>,
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub calls: Vec<ToolCall>,
    #[serde(default)]
    pub call_id: Option<String>,
}
impl Message {
    pub fn text(role: &str, content: impl Into<String>) -> Self {
        Self {
            run: None,
            finish: None,
            role: role.into(),
            content: content.into(),
            calls: vec![],
            call_id: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub start: usize,
    pub end: usize,
    pub source_digest: u64,
    pub text: String,
    pub generator: String,
    #[serde(default = "enabled")]
    pub active: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub recovery: crate::RecoveryState,
    pub id: Id,
    pub messages: Vec<Message>,
    pub summaries: Vec<Summary>,
    pub context_tokens: usize,
    pub context_revision: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub id: Id,
    pub agent: Id,
    pub task: Id,
    pub lease: u64,
    pub state: RunState,
    pub prompt: String,
    pub tools: Vec<ToolSpec>,
    pub text: String,
    pub error: Option<Error>,
    pub steps: usize,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub requests: Vec<RequestRecord>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestRecord {
    /// 与实际请求同一次冻结的来源元数据；不在发送后重新读取文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<crate::instructions::InstructionInventory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<crate::ModelFinish>,
    pub model: String,
    pub system_prompt: String,
    pub tools: Vec<ToolSpec>,
    pub context_revision: u64,
    #[serde(default)]
    pub runtime_context: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input: Value,
    pub output: Value,
    pub generation: u64,
    pub permission: Permission,
    pub parallel: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Permission {
    Read,
    Write,
    Execute,
    Manage,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum InteractionKind {
    Approval {
        tool: String,
        arguments: Value,
    },
    Question {
        question: String,
        options: Vec<String>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Interaction {
    pub id: Id,
    pub agent: Id,
    pub task: Id,
    pub run: Id,
    pub lease: u64,
    pub kind: InteractionKind,
    pub answer: Option<String>,
    pub expired: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mail {
    pub id: Id,
    pub from: Id,
    pub to: Id,
    pub task: Option<Id>,
    pub reply_to: Option<Id>,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolExecution {
    /// generation仅在注册进程内唯一；缺失或来自旧宿主时，屏幕使用默认展示，不调用当前展示器
    #[serde(default)]
    pub tool_session: Option<String>,
    /// 原工具注册代次，供展示器和历史关联校验；0表示旧记录无法确定代次
    #[serde(default)]
    pub tool_generation: u64,
    #[serde(default)]
    pub approval: Option<crate::ApprovalSource>,
    pub id: String,
    pub run: Id,
    pub agent: Id,
    pub name: String,
    pub arguments: Value,
    pub state: String,
    pub output: Option<Value>,
    pub error: Option<Error>,
    #[serde(default)]
    pub progress: String,
    #[serde(default)]
    pub started_ms: u64,
    #[serde(default)]
    pub finished_ms: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Snapshot {
    #[serde(default)]
    pub approval: crate::ApprovalPolicy,
    pub sequence: u64,
    pub next_id: Id,
    pub agents: BTreeMap<Id, Agent>,
    pub tasks: BTreeMap<Id, Task>,
    pub sessions: BTreeMap<Id, Session>,
    pub runs: BTreeMap<Id, Run>,
    pub interactions: BTreeMap<Id, Interaction>,
    pub mail: Vec<Mail>,
    pub tools: Vec<ToolExecution>,
    pub roles: BTreeMap<String, Role>,
    pub notices: Vec<String>,
    #[serde(default)]
    pub catalog: Vec<ToolSpec>,
    #[serde(default)]
    pub lua_tools: Vec<crate::LuaToolDefinition>,
    #[serde(default)]
    pub components: Vec<ComponentStatus>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComponentStatus {
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub retired: bool,
    #[serde(default)]
    pub dependencies: Vec<ComponentDependency>,
    #[serde(default)]
    pub pending_effects: usize,
    #[serde(default)]
    pub failed_effect: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub name: String,
    pub state: String,
    pub epoch: u64,
    pub blockers: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentDependency {
    pub slot: String,
    pub provider: String,
    pub provider_id: String,
    pub epoch: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum EventKind {
    Changed,
    TextDelta { run: Id, text: String },
    ToolProgress { call: String, text: String },
    Closed,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub sequence: u64,
    pub kind: EventKind,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Command {
    SetYolo {
        scope: crate::ApprovalScope,
        enabled: bool,
    },
    AddApprovalRule {
        scope: crate::ApprovalScope,
        tool: String,
        pattern: String,
    },
    RemoveApprovalRule {
        scope: crate::ApprovalScope,
        id: Id,
    },
    ClearApprovalRules {
        scope: crate::ApprovalScope,
    },
    /// 可信宿主已装配Provider后发布其模型与预算，不向模型工具授予此入口
    RegisterProvider(Box<crate::ProviderConfig>),
    RebuildContext {
        agent: Id,
    },
    CancelCurrent {
        agent: Id,
    },
    CreateWorkspace {
        root: PathBuf,
        destination: PathBuf,
    },
    SetAgentEnabled {
        agent: Id,
        enabled: bool,
    },
    LoadLua(crate::LuaToolDefinition),
    UnloadTool {
        name: String,
    },
    CreateAgent {
        name: String,
        role: String,
        model: String,
        workspace: PathBuf,
    },
    CreateTask {
        title: String,
        acceptance: String,
        parent: Option<Id>,
        dependencies: Vec<Id>,
    },
    Assign {
        task: Id,
        agent: Id,
        revision: u64,
    },
    Pause {
        task: Id,
        revision: u64,
    },
    Resume {
        task: Id,
        revision: u64,
    },
    Cancel {
        task: Id,
        revision: u64,
        cascade: bool,
    },
    Handoff {
        task: Id,
        agent: Id,
        revision: u64,
    },
    Accept {
        task: Id,
        revision: u64,
    },
    Rework {
        task: Id,
        revision: u64,
        instruction: String,
    },
    Answer {
        interaction: Id,
        answer: String,
    },
    Send {
        from: Id,
        to: Id,
        task: Option<Id>,
        reply_to: Option<Id>,
        text: String,
    },
    UpdateRole(Role),
    ChangeModel {
        agent: Id,
        model: String,
    },
    Compress {
        agent: Id,
    },
}
impl Command {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::SetYolo { .. } => "SetYolo",
            Self::AddApprovalRule { .. } => "AddApprovalRule",
            Self::RemoveApprovalRule { .. } => "RemoveApprovalRule",
            Self::ClearApprovalRules { .. } => "ClearApprovalRules",
            Self::RebuildContext { .. } => "RebuildContext",
            Self::CancelCurrent { .. } => "CancelCurrent",
            Self::CreateWorkspace { .. } => "CreateWorkspace",
            Self::SetAgentEnabled { .. } => "SetAgentEnabled",
            Self::LoadLua(_) => "LoadLua",
            Self::UnloadTool { .. } => "UnloadTool",
            Self::CreateAgent { .. } => "CreateAgent",
            Self::CreateTask { .. } => "CreateTask",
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
            Self::ChangeModel { .. } => "ChangeModel",
            Self::Compress { .. } => "Compress",
            Self::RegisterProvider(_) => "RegisterProvider",
        }
    }
}

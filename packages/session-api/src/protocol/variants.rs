//! 枚举协议保留业务错误字段及所有可检查终态
// units 是无载荷分支，tuples 将 Rust 单值分支映射为有名字的 wire 字段，
// records 保留具名多字段分支；三组最终由同一个 wire_enum 生成具名 Dto。
// 例如 ModelEvent::Text(String) 编码为 agent.model_event/v2 的 Text{text}，
// 身份由显式 DTO 生成；serde 标签与 JSON 文本只在边界解析，未知分支或缺失字段直接拒绝。
// Error 是普通业务载荷：ModelHttp.status/retry_after_ms 必须无损保留，
// 才能由 Provider 决定重试；编码失败才是外层 composition_compat::Error。
use super::*;
use crate::adapter::TokenCounting;
wire_enum!(execution_subject, ExecutionSubject, "agent.execution_subject",
    units [], tuples [ConversationTurn(id: Id), Task(id: Id), Subagent(id: Id)],
    records []);
wire_enum!(task_state, TaskState, "agent.task_state",
    units [Unassigned, Queued, Running, AwaitingInput, Pausing, Paused,
        Cancelling, Cancelled, Blocked, AwaitingReview, Completed, Failed,
            Interrupted],
    tuples [], records []);
wire_enum!(run_state, RunState, "agent.run_state",
    units [Compressing, Queued, Generating, ExecutingTools, AwaitingInput,
        Cancelling, Completed, Cancelled, Failed, Interrupted],
    tuples [], records []);
identity_field!(Permission);
wire_enum!(interaction_kind, InteractionKind, "agent.interaction_kind",
units [], tuples [], records [
    Approval { tool: String, arguments: serde_json::Value },
    Question { question: String, options: Vec<String> },
]);
wire_enum!(event_kind, EventKind, "agent.event_kind",
units [Changed, Closed], tuples [], records [
    TextDelta { run: Id, text: String }, ToolProgress { call: String,
        text: String },
]);
wire_enum!(approval_scope, ApprovalScope, "agent.approval_scope",
    units [Workspace], tuples [Agent(agent: Id)], records []);
wire_enum!(approval_source, ApprovalSource, "agent.approval_source",
    version = 2,
units [], tuples [], records [
    Yolo { scope: ApprovalScope }, Rule { scope: ApprovalScope, id: Id },
    Policy { source: String, rule: Option<String>, revision: u64 },
]);
wire_enum!(stop_reason, StopReason, "agent.stop_reason",
    units [Stop, Length, ToolUse, ContentFilter, Error, Aborted], tuples [],
        records []);
wire_enum!(content_block, ContentBlock, "agent.content_block",
units [], tuples [], records [
    Text { text: String }, Image { image: ImageRef },
]);
wire_enum!(model_event, ModelEvent, "agent.model_event", version = 3,
units [Finished], tuples [Replay(replay: ModelReplay), Text(text: String),
    Call(call: ToolCall),
        End(finish: ModelFinish), UsageDetails(usage: ModelUsage)],
    records [Usage { input: u64, output: u64 }]);
external_units!(
    timeout_phase,
    ModelTimeoutPhase,
    "agent.model_timeout_phase",
    1,
    [Connect, ResponseHeaders, ResponseBody]
);
external_units!(
    token_counting,
    TokenCounting,
    "agent.token_counting",
    1,
    [Conservative, Exact]
);
identity_field!(crate::WorkspaceDiagnostic);
wire_enum!(error, Error, "agent.error", version = 12,
units [ContextBudgetExceeded, Cancelled, RequestInterrupted, Interrupted,
    NoAvailableModel,
    NetworkAuditBeforeSend, NetworkAuditAfterSend],
tuples [Recovery(reason: crate::RecoveryError),
    WorkspaceUnavailable(diagnostic: crate::WorkspaceDiagnostic),
    SourceWindowRebuildRequired(reason: crate::MaterializationReason),
    Collaboration(reason: crate::collaboration::Failure),
    Credential(reason: crate::credentials::CredentialFailure),
    Lsp(reason: crate::lsp::Failure),
    TaskCompletionUnavailable(model: String),
    TaskBudgetExceeded(dimension: TaskBudgetDimension),
    TaskCompletionRejected(reason: TaskCompletionRejection),
    Configuration(message: String), Unknown(message: String),
        InvalidTransition(message: String),
    PermissionDenied(message: String), ToolUnavailable(name: String),
        InvalidArguments(message: String),
    InvalidOutput(message: String), Model(message: String),
        Io(message: String), PartialEffects(message: String),
    Protocol(message: String), Knowledge(error: magumu_knowledge::Error),
    PermissionRejected(denial: crate::permission::PermissionDenied),
    Resource(error: crate::resources::ResourceError),
    Compute(error: crate::ComputeError)],
records [
    Conflict { expected: u64, actual: u64 },
    ThinkingUnsupported { model: String, level: magumu_knowledge::Thinking },
    FileAccess { path: String, reason: FileFailure },
    SourceChanged { expected: String, actual: String },
    ModelIncomplete { reason: String },
        ModelTransport { phase: ModelTimeoutPhase },
    ModelTimeout { phase: ModelTimeoutPhase, timeout_ms: u64 },
    ProviderExhausted { failures: Vec<crate::model_selection::failover::AttemptFailure>, published: bool },
    ModelHttp { status: u16, code: Option<Box<str>>, message: String,
        retry_after_ms: Option<u64> },
    CommandFailed { code: Option<i32>, stdout: String, stderr: String,
        truncated: bool },
    Language { backend: String, message: String },
]);
identity_field!(FileFailure);
identity_field!(crate::ComputeError);
identity_field!(crate::RecoveryError);
identity_field!(crate::MaterializationReason);
wire_enum!(command, Command, "agent.command", version = 13,
units [], tuples [Collaborate(action: crate::collaboration::Action),
    CreateIndependentAgent(request: crate::agent_creation::CreateAgentRequest),
    RegisterProvider(provider: Box<ProviderConfig>),
    LoadLua(definition: LuaToolDefinition), UpdateRole(role: Role),
    SetDefaultModel(model: String)],
records [
    AssignTask { task: Id, agent: Id, revision: u64 },
    StartAssignedTask { task: Id, revision: u64 },
    SetTaskDependencies { task: Id, revision: u64, dependencies: Vec<Id> },
    SplitTask { task: Id, revision: u64, nodes: Vec<TaskSplitNode> },
    StopTask { task: Id, revision: u64, blocked: bool,
        reason: String, evidence: String },
    StartTask { agent: Id, title: String, acceptance: String,
        budget: TaskBudget, blocks: Vec<ContentBlock> },
    SendMessage { agent: Id, text: String, blocks: Vec<ContentBlock> },
    SetThinking { agent: Option<Id>,
        thinking: Option<magumu_knowledge::Thinking> },
    UpdateRolePrompt { role: String, expected: Role, prompt: String },
    ApproveCapability { name: String, revision: u64 },
    RevokeCapability { name: String },
    SetYolo { scope: ApprovalScope, enabled: bool },
    ReplacePermissions { scope: ApprovalScope,
        rules: Vec<crate::permission::Rule> },
    AddApprovalRule { scope: ApprovalScope, tool: String, pattern: String },
    RemoveApprovalRule { scope: ApprovalScope, id: Id },
    ClearApprovalRules { scope: ApprovalScope },
    RebuildContext { agent: Id }, FlushContext { agent: Id },
        CancelCurrent { agent: Id },
    ClearSession { agent: Id }, Interject { agent: Id, text: String },
    WithdrawInput { agent: Id, id: Option<Id> },
    StartBtw { agent: Id, text: String },
    CloseBtw { run: Id },
    UpdateInput { agent: Id, id: Id, text: String, blocks: Vec<ContentBlock> },
    StopCurrent { agent: Id, force: bool },
    SetSupervisor { agent: Id, enabled: bool },
    CreateWorkspace { root: PathBuf, destination: PathBuf },
    RestartAgent { agent: Id }, DestroyAgent { agent: Id },
    SetAgentEnabled { agent: Id, enabled: bool }, UnloadTool { name: String },
    RetryAgentWorkspace { agent: Id },
    CreateAgent { name: String, role: String, model: String,
        workspace: PathBuf },
    CreateExternalAgent { name: String, role: String, backend: String,
        workspace: PathBuf },
    CreateTask { title: String, acceptance: String, parent: Option<Id>,
        dependencies: Vec<Id> },
    CreateTaskWithContent {
        title: String, acceptance: String, parent: Option<Id>,
        dependencies: Vec<Id>, blocks: Vec<ContentBlock>,
    },
    Assign { task: Id, agent: Id, revision: u64 },
    Pause { task: Id, revision: u64 }, Resume { task: Id, revision: u64 },
    Cancel { task: Id, revision: u64, cascade: bool },
    Handoff { task: Id, agent: Id, revision: u64 },
    Accept { task: Id, revision: u64 },
    Rework { task: Id, revision: u64, instruction: String },
    Answer { interaction: Id, answer: String },
    Send { from: Id, to: Id, task: Option<Id>, reply_to: Option<Id>,
        text: String },
    ChangeModel { agent: Id, model: String }, Compress { agent: Id },
]);
wire_enum!(token_input, TokenInput, "agent.token_input", version = 2,
    units [], tuples [Text(text: String), Messages(messages: Vec<Message>),
        Tools(tools: Vec<ToolSpec>)],
    records [Request { messages: Vec<Message>, tools: Vec<ToolSpec> }]);

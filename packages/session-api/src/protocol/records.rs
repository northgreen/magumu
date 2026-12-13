//! 固定业务记录的 wire 字段清单；序列化存储结构保持独立
// 每条 wire_struct 声明固定 agent.*/v1 身份及全部必需字段，字段顺序不作身份。
// 左侧模块名隔离生成的 Dto，第二项是已有业务类型，字符串是稳定协议名。
// 类型经 ProtocolField 映射：JSON→Data、PathBuf→PathValue、map→有类型 entry。
// Option 显式编码可选值，不代表解码时可以省略字段；新增字段需审查协议版本。
use super::*;
use crate::adapter::{Capabilities, Descriptor, OpenRequest};
use crate::model_catalog::{Metadata, Price, ResolvedMetadata};
use crate::model_selection::ModelSelection;
use crate::model_selection::failover::AttemptFailure;
identity_field!(
    TaskBudget,
    TaskUsage,
    TaskCompletion,
    TaskBudgetDimension,
    TaskCompletionRejection
);
external_struct!(attempt_failure, AttemptFailure,
    "agent.provider_attempt_failure", 1, {
    kind: String, status: Option<u16>, phase: Option<ModelTimeoutPhase>,
        timeout_ms: Option<u64>,
});
identity_field!(crate::permission::Rule);
identity_field!(crate::network_audit::Correlation);
identity_field!(crate::permission::Audit);
identity_field!(crate::permission::PermissionDenied);
external_struct!(model_selection, ModelSelection, "agent.model_selection", 1, {
    requested: Option<String>, resolved: String, reason: String,
});
external_struct!(catalog_price, Price, "agent.catalog_price", 1, {
    input_usd_per_million: Option<f64>, output_usd_per_million: Option<f64>,
    cache_read_usd_per_million: Option<f64>,
    cache_write_usd_per_million: Option<f64>,
});
external_struct!(catalog_metadata, Metadata, "agent.catalog_metadata", 2, {
    context_length: Option<usize>, max_output_tokens: Option<usize>,
    input_modalities: Option<Vec<String>>, tools: Option<bool>,
    reasoning: Option<bool>, cache: Option<bool>, price: Option<Price>,
    thinking_levels: Option<Vec<magumu_model::settings::ThinkingMetadata>>,
});
external_struct!(resolved_metadata, ResolvedMetadata,
    "agent.resolved_model_metadata", 1, {
    metadata: Metadata, sources: BTreeMap<String, String>,
});
wire_struct!(agent, Agent, "agent.agent", version = 2, {
    backend: Option<String>,
    id: Id, name: String, role: String, model: String, workspace: PathBuf,
    session: Id, current: Option<Id>, queue: Vec<Id>, revision: u64,
        enabled: bool,
});
wire_struct!(execution, Execution, "agent.execution", {
    blocks: Vec<ContentBlock>,
    id: Id, title: String, assigned: Option<Id>, state: TaskState,
        revision: u64,
    lease: u64, attempts: Vec<Id>, result: Option<String>, error: Option<Error>,
    authority: Option<Vec<String>>, ceiling: Option<Role>,
    handoff_ceilings: BTreeMap<Id, Role>,
});
wire_struct!(task, Task, "agent.task", version = 3, {
    budget: TaskBudget, usage: TaskUsage, completion: Option<TaskCompletion>,
    execution: Execution, acceptance: String,
    parent: Option<Id>, dependencies: Vec<Id>,
});
wire_struct!(conversation_turn, ConversationTurn, "agent.conversation_turn", {
    execution: Execution, session: Id,
});
wire_struct!(tool_call, ToolCall, "agent.tool_call", {
    id: String, name: String, arguments: serde_json::Value,
});
wire_struct!(message, Message, "agent.message", version = 3, {
    recorded_at_ms: Option<u64>,
    blocks: Vec<ContentBlock>, replay: Option<ModelReplay>,
    run: Option<Id>, finish: Option<ModelFinish>, role: String, content: String,
    calls: Vec<ToolCall>, call_id: Option<String>,
});
wire_struct!(image_ref, ImageRef, "agent.image_ref", {
    digest: String, mime: String, width: u32, height: u32,
    bytes: u64, source: String,
});
wire_struct!(tool_output, ToolOutput, "agent.tool_output", {
    value: serde_json::Value, content: Vec<ContentBlock>,
});
wire_struct!(model_replay, ModelReplay, "agent.model_replay", {
    domain: String, items: Vec<serde_json::Value>, summary: Vec<String>,
});
wire_struct!(summary, Summary, "agent.summary", {
    start: usize, end: usize, source_digest: u64, text: String,
    generator: String, active: bool,
});
wire_struct!(session, Session, "agent.session", {
    recovery: RecoveryState,
    id: Id, messages: Vec<Message>, summaries: Vec<Summary>,
    context_tokens: usize, context_revision: u64,
});
wire_struct!(run, Run, "agent.run", version = 2, {
    subject: ExecutionSubject,
    id: Id, agent: Id, task: Id, lease: u64, state: RunState, prompt: String,
    tools: Vec<ToolSpec>, text: String, error: Option<Error>, steps: usize,
    input_tokens: u64, output_tokens: u64, requests: Vec<RequestRecord>,
});
identity_field!(crate::capability::Selection);
wire_struct!(request_record, RequestRecord, "agent.request_record",
    version = 5, {
    thinking: Option<magumu_knowledge::Thinking>,
    parent_request: Option<usize>, failure: Option<Error>,
    selection: crate::capability::Selection,
    context_usage: Option<ContextUsage>,
    usage: Option<ModelUsage>,
    instructions: Option<crate::instructions::InstructionInventory>,
    finish: Option<ModelFinish>, model: String, system_prompt: String,
    tools: std::sync::Arc<[ToolSpec]>, context_revision: u64,
        runtime_context: String,
});
identity_field!(ToolSpec);
wire_struct!(interaction, Interaction, "agent.interaction", {
    id: Id, agent: Id, task: Id, run: Id, lease: u64, kind: InteractionKind,
    answer: Option<String>, expired: bool,
});
identity_field!(MailDelivery, SchedulingWait);
wire_struct!(mail, Mail, "agent.mail", version = 3, {
    delivery: MailDelivery,
    id: Id, from: Id, to: Id, task: Option<Id>, reply_to: Option<Id>,
        text: String,
});
wire_struct!(tool_execution, ToolExecution, "agent.tool_execution",
    version = 2, {
    tool_session: Option<String>, tool_generation: u64,
    approval: Option<ApprovalSource>, id: String, run: Id, agent: Id,
        name: String,
    arguments: serde_json::Value, state: String,
        output: Option<serde_json::Value>,
    error: Option<Error>, progress: String, started_ms: u64,
        finished_ms: Option<u64>,
});
identity_field!(crate::capability::Grant);
wire_struct!(interjection, Interjection, "agent.interjection", version = 3, {
    withdrawn: bool,
    blocks: Vec<ContentBlock>,
    id: Id, agent: Id, session: Id, run: Option<Id>, delivered: bool,
    text: String,
});
use crate::subagent::Domain;
identity_field!(SourceRef);
wire_struct!(subagent_domain, Domain, "agent.subagent_domain", version = 4, {
    parent_sources: Vec<SourceRef>,
    read_only: bool,
    parent_run: Option<Id>, owner_agent: Option<Id>, owner_session: Option<Id>,
    run: Id, task: Id, agent: Agent, depth: usize, drained: bool,
    max_steps: Option<usize>,
});
identity_field!(TaskMetadata, TaskSplitNode, TaskExit);
identity_field!(AgentLifecycle, AgentLifecycleOperation, AgentLifecycleStage);
wire_struct!(snapshot, Snapshot, "agent.snapshot", version = 11, {
    agent_lifecycle: BTreeMap<Id, AgentLifecycle>,
    workspace_failures: BTreeMap<Id, WorkspaceDiagnostic>,
    workspace_recoveries: BTreeMap<Id, WorkspaceDiagnostic>,
    retired_agents: BTreeMap<Id, Agent>,
    scheduling: BTreeMap<Id, SchedulingWait>,
    created_agents: BTreeMap<Id, crate::agent_creation::CreatedAgentGrant>,
    dedicated_roles: Vec<crate::agent_creation::DedicatedRole>,
    collaboration: crate::collaboration::State,
    task_metadata: BTreeMap<Id, TaskMetadata>,
    internal_executions: BTreeMap<Id, Execution>,
    turns: BTreeMap<Id, ConversationTurn>,
    thinking: Option<magumu_knowledge::Thinking>,
    agent_thinking: BTreeMap<Id, magumu_knowledge::Thinking>,
    run_sessions: BTreeMap<Id, Id>,
    subagents: BTreeMap<Id, crate::subagent::Domain>,
    supervisors: Vec<Id>,
    interjections: Vec<Interjection>,
    capability_grants: Vec<crate::capability::Grant>,
    tool_selections: BTreeMap<String, crate::capability::Selection>,
    resources: BTreeMap<Id, crate::resources::Status>,
    default_model: Option<String>, default_model_source: String,
    model_selections: BTreeMap<Id, ModelSelection>,
    model_metadata: BTreeMap<String, ResolvedMetadata>,
    approval: ApprovalPolicy, sequence: u64, next_id: Id,
    agents: BTreeMap<Id, Agent>, tasks: BTreeMap<Id, Task>,
    sessions: BTreeMap<Id, Session>, runs: BTreeMap<Id, Run>,
    interactions: BTreeMap<Id, Interaction>, mail: Vec<Mail>,
    tools: Vec<ToolExecution>, roles: BTreeMap<String, Role>,
        notices: Vec<String>,
    catalog: Vec<ToolSpec>, lua_tools: Vec<LuaToolDefinition>,
    components: Vec<ComponentStatus>,
});
identity_field!(
    crate::collaboration::State,
    crate::collaboration::Action,
    crate::collaboration::Failure
);
identity_field!(
    crate::agent_creation::CreateAgentRequest,
    crate::agent_creation::CreatedAgentGrant,
    crate::agent_creation::DedicatedRole
);
wire_struct!(component_status, ComponentStatus,
    "agent.component_status", version = 2, {
    requires: Vec<String>, optional: Vec<String>,
    provides: Vec<String>, id: String,
        parent: Option<String>,
    retired: bool, dependencies: Vec<ComponentDependency>,
        pending_effects: usize,
    failed_effect: Option<String>, error: Option<String>, name: String,
    state: String, epoch: u64, blockers: Vec<String>,
});
wire_struct!(component_dependency, ComponentDependency,
    "agent.component_dependency", {
    slot: String, provider: String, provider_id: String, epoch: u64,
});
wire_struct!(event, Event, "agent.event", { sequence: u64, kind: EventKind });
wire_struct!(role, Role, "agent.role", version = 4, {
    disabled_tools: Vec<String>, disabled_capabilities: Vec<String>,
    capabilities: Vec<String>,
    permissions: Vec<crate::permission::Rule>,
    name: String, system_prompt: String, system_prompt_file: Option<PathBuf>,
    tools: Vec<String>, write: bool, execute: bool, manage: bool,
        confirm_write: bool,
});
wire_struct!(lua_tool, LuaToolDefinition, "agent.lua_tool_definition", {
    name: String, description: String, input: serde_json::Value,
    output: serde_json::Value, source: String,
});
external_struct!(provider, ProviderConfig, "agent.provider_config", 4, {
    name: String, adapter: String, adapter_version: u32, endpoint: String,
    api_key_env: Option<String>, timeouts: ModelTimeouts, retry: RetryPolicy,
    api_key: Option<crate::credentials::CredentialSource>,
    max_concurrent: usize, options: serde_json::Value,
    discovery: Option<crate::discovery::DiscoverySettings>,
        models: Vec<ModelConfig>,
});
external_struct!(model_config, ModelConfig, "agent.model_config", 4, {
    prompt_file: Option<PathBuf>,
    tools: Option<bool>,
    thinking_levels: Option<Vec<magumu_model::settings::ThinkingMetadata>>,
    input_modalities: Option<Vec<String>>,
    name: String, model: String, context_length: usize,
        max_output_tokens: Option<usize>,
    output_limit: Option<usize>, output_reserve: Option<usize>,
        parameters: serde_json::Value,
});
external_struct!(retry_policy, RetryPolicy, "agent.retry_policy", 4, {
    failover: Vec<String>,
    max_attempts: Option<u64>, initial_delay_ms: u64, max_delay_ms: u64,
    statuses: Vec<u16>, transport_errors: bool, rules: Vec<RetryRule>,
});
external_struct!(retry_rule, RetryRule, "agent.retry_rule", 2, {
    id: String, http_status: Option<Vec<u16>>, code: Option<Vec<String>>,
    message_regex: Option<String>, max_attempts: Option<Option<u64>>,
    initial_delay_ms: Option<u64>, max_delay_ms: Option<u64>,
});
external_struct!(model_timeouts, ModelTimeouts, "agent.model_timeouts", 1, {
    connect_ms: Option<u64>, response_headers_ms: Option<u64>,
        read_idle_ms: Option<u64>,
});
wire_struct!(approval_settings, ApprovalSettings, "agent.approval_settings",
    version = 2, {
    yolo: Option<bool>, rules: Vec<ApprovalRule>,
    permissions: Vec<crate::permission::Rule>,
});
wire_struct!(approval_rule, ApprovalRule, "agent.approval_rule", {
    id: Id, tool: String, pattern: String,
});
wire_struct!(approval_policy, ApprovalPolicy, "agent.approval_policy",
    version = 2, {
    workspace: ApprovalSettings, agents: BTreeMap<Id, ApprovalSettings>,
    revision: u64, audit: Vec<crate::permission::Audit>,
});
wire_struct!(model_request, ModelRequest, "agent.model_request", version = 3, {
    audit: Option<crate::network_audit::Correlation>,
    thinking: Option<magumu_knowledge::Thinking>,
    cache_key: Option<String>,
    messages: Vec<Message>, tools: Vec<ToolSpec>, output_limit: Option<usize>,
});
wire_struct!(model_finish, ModelFinish, "agent.model_finish", {
    reason: StopReason, raw_reason: Option<String>,
});
wire_struct!(context_builder, ContextBuilder, "agent.context_builder", {
    limit: usize, output_reserve: usize, margin: usize,
});
wire_struct!(open_request, OpenRequest, "agent.adapter_open", version = 4, {
    provider: ProviderConfig, model: ModelConfig,
});
external_struct!(descriptor, Descriptor, "agent.adapter_descriptor", 1, {
    capabilities: Capabilities, options: serde_json::Value,
        parameters: serde_json::Value,
});
external_struct!(capabilities, Capabilities, "agent.adapter_capabilities", 2, {
    thinking: Vec<magumu_model::settings::ThinkingMetadata>,
    input: Vec<String>, tools: bool,
    token_count: crate::adapter::TokenCounting, authentication: Vec<String>,
});

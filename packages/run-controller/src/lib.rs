//! 受管运行控制、实时授权与持久提交。
#[cfg(test)]
extern crate self as magumu_run_controller;
mod approval;
mod btw;
mod btw_persistence;
mod btw_snapshot;
pub mod capability;
mod checkpoint;
pub mod command_syntax;
pub mod components;
mod compute_error;
mod compute_payload;
mod config;
mod input_queue;
mod mailbox;
pub mod permission;
mod run_control;
pub mod subagent;
pub(crate) use collaboration::{
    AutomaticStateExt, CollaborationMessagesExt, CollaborationRoutingExt,
    CollaborationStateExt,
};
pub(crate) use context_usage::ContextUsageExt;
pub(crate) use permission::PermissionDeniedExt;
pub(crate) use subagent::SubagentSnapshotExt;
pub(crate) use task_budget::TaskBudgetExt;
#[cfg(test)]
#[path = "../tests/support/managed_http.rs"]
pub(crate) mod test_model_support;
#[cfg(test)]
#[path = "../../test-support/tool_provider.rs"]
pub(crate) mod test_tool_provider;
pub use approval::{
    ApprovalPolicy, ApprovalPolicyExt, ApprovalRule, ApprovalScope,
    ApprovalScopeExt, ApprovalSettings, ApprovalSource, ApprovalSourceExt,
};
pub mod attachments;
mod context;
mod context_query;
mod context_tools;
pub mod module_capabilities;
pub use magumu_session_api::ContextTool;
pub use magumu_session_api::ProjectIdentity;
mod agent_lifecycle;
mod context_usage;
mod coordinator;
pub mod discovery;
mod dispatch;
mod inspection;
mod instruction_preparation;
pub mod instructions;
mod journal;
mod lua;
pub mod runtime_prompt;
pub use attachments::AttachmentStore;
pub use magumu_session_api::{ContentBlock, ImageRef, ToolOutput};
pub mod model_bridge;
pub use context_usage::{ContextUsage, ContextUsagePart, ContextUsageSegment};
pub(crate) use model_bridge as model;
pub mod lsp;
pub mod model_selection;
mod model_timeouts;
pub mod network_audit;
pub(crate) use magumu_context::RuntimePromptExt;
pub(crate) use network_audit::CorrelationExt;
mod prompt_cache;
mod retry_failure;
pub mod thinking;
pub use retry_failure::RetryFailure;
pub mod protocol;
pub(crate) use magumu_context::ProjectIdentityExt;
pub use magumu_session_api::ModelTimeoutPhase;
pub use model_timeouts::ModelTimeouts;
pub use protocol::tool_presenter_v2::ToolExecution1;
pub mod agent_creation;
mod agent_creation_engine;
pub mod collaboration;
mod collaboration_automatic;
mod collaboration_delivery;
mod collaboration_effects;
mod collaboration_engine;
mod collaboration_routing;
mod collaboration_runtime;
mod collaboration_tasks;
mod collaboration_tools;
mod collaboration_visibility;
pub(crate) use collaboration_automatic::CollaborationAutomaticSnapshotExt;
pub(crate) use collaboration_delivery::CollaborationDeliverySnapshotExt;
pub(crate) use collaboration_routing::CollaborationRoutingSnapshotExt;
pub(crate) use collaboration_tasks::CollaborationTaskSnapshotExt;
pub(crate) use collaboration_visibility::CollaborationVisibilitySnapshotExt;
pub mod json_order;
mod request_control;
mod role_updates;
mod runner;
mod scheduler;
mod task_budget;
mod task_commands;
mod task_completion;
mod task_management;
mod task_review;
mod task_tools;
pub use task_management::*;
#[cfg(test)]
mod task_completion_tests;
#[cfg(test)]
mod task_review_tests;
pub use magumu_session_api::{
    ComputeError, TaskBudget, TaskBudgetDimension, TaskCompletion,
    TaskCompletionRejection, TaskUsage,
};
pub mod schema;
mod tools;
mod types;
pub mod vcs;
mod workspace;
pub use composition_host::Application;
pub use config::*;
pub use context::*;
pub use coordinator::*;
pub use journal::*;
pub use lua::*;
pub use magumu_session_api::{
    ContextInspection, ContextInspectionRequest, InspectionMaterialization,
};
pub use magumu_session_api::{Error, Result};
pub use magumu_tools_provider::{Permission, ToolSpec};
pub use model::*;
pub use prompt_cache::*;
pub use tools::*;
pub use types::*;
pub use vcs::create_worktree;
pub use workspace::*;

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
pub mod credentials;
pub mod knowledge;
pub mod model_catalog;
pub mod resources;

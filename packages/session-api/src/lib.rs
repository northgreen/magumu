//! 会话命令、查询和持久快照的稳定数据合同。
//!
//! 本包保留磁盘字段及组件 Shape 身份；执行和状态推进由各能力所有者处理。
pub mod agent_creation;
mod approval;
pub mod attachments;
pub mod capability;
pub mod collaboration;
mod compute_error;
mod context_tool;
mod context_usage;
pub mod control;
pub use context_tool::ContextTool;
pub use control::Client;

impl control::CoordinatorService {
    /// 取得会话管理服务的完整组件合同。
    pub fn contract() -> composition_compat::Contract {
        <Self as composition_compat::ExportObject>::contract()
    }
}
pub mod entity_query;
mod error;
mod error_debug;
pub mod history;
pub mod history_access;
pub mod inspection;
pub mod instructions;
mod mail;
mod materialization;
mod model_data;
mod model_replay;
pub mod network_audit;
pub mod permission;
mod prompt_instructions;
pub mod protocol;
mod recovery;
pub mod resources;
mod role;
pub mod role_inspection;
pub mod runtime_prompt;
pub mod source_window;
pub mod source_work;
pub mod subagent;
mod task_budget;
mod task_management;
pub mod tool_inspection;
mod types;

pub use approval::*;
pub use attachments::{ContentBlock, ImageRef, ToolOutput};
pub use compute_error::ComputeError;
pub use context_usage::{ContextUsage, ContextUsagePart, ContextUsageSegment};
pub use error::{
    Error, WorkspaceDiagnostic, WorkspaceFailure, WorkspaceOperation,
};
pub use inspection::{
    ContextInspection, ContextInspectionRequest, InspectionMaterialization,
};
pub use magumu_model::{
    ModelSettings as ModelConfig, ModelTimeoutPhase, ModelTimeouts, ModelUsage,
    ProviderSettings as ProviderConfig, RetryPolicy, RetryRule,
};
pub use magumu_tools_provider::workspace::FileFailure;
pub use magumu_tools_provider::{Permission, ToolSpec};
pub use mail::{MailDelivery, SchedulingWait};
pub use materialization::*;
pub use model_data::*;
pub use model_replay::ModelReplay;
pub use prompt_instructions::*;
pub use recovery::*;
pub use role::{LuaToolDefinition, Role};
pub use task_budget::*;
pub use task_management::*;
pub use types::*;

/// 会话操作的显式业务结果。
pub type Result<T> = std::result::Result<T, Error>;

/// 模型凭据使用所属领域的唯一数据声明。
pub mod credentials {
    pub use magumu_model::credentials::{
        CredentialCommand, CredentialFailure, CredentialSource,
    };
}
/// 目录元数据使用模型领域的唯一声明。
pub mod model_catalog {
    pub use magumu_model::model_catalog::{Metadata, Price, ResolvedMetadata};
}
/// 身份选择与失败链的数据视图。
pub mod model_selection {
    pub use magumu_model::model_selection::CONFIGURATION_GUIDE;
    pub use magumu_model::model_selection::ModelSelection;
    /// 已发生网络尝试的失败证据。
    pub mod failover {
        pub use magumu_model::failover::AttemptFailure;
    }
}
/// 发现设置由模型领域统一声明。
pub mod discovery {
    pub use magumu_model::discovery::DiscoverySettings;
}
/// 语言服务器的明确失败由工具领域统一声明。
pub mod lsp {
    pub use magumu_tools_provider::lsp::Failure;
}
/// 适配器声明的数据视图。
pub mod adapter {
    pub use magumu_model::settings::descriptor::TokenCounting;
    pub use magumu_model::{Capabilities, Descriptor};
    /// 已冻结的 Provider 和模型配置。
    #[derive(Clone, Debug)]
    pub struct OpenRequest {
        /// 已选择的 Provider。
        pub provider: crate::ProviderConfig,
        /// 已选择的模型。
        pub model: crate::ModelConfig,
    }
}

/// 宿主受管组合根，客户端始终复用相同实例。
pub use composition_host::Application;
/// 本地有所有权异步操作。
pub type LocalFuture<T> = composition_compat::LocalFuture<T>;
mod attachment_client;
pub mod command_syntax;
pub mod components;
pub mod knowledge;
pub mod module_capabilities;
pub mod thinking;
mod tool_failure;
pub mod vcs;
pub use attachment_client::AttachmentStore;
pub use protocol::tool_presenter_v2::ToolExecution1;

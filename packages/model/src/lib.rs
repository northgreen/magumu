//! 中立模型领域：受管生成、HTTP编解码、凭据、目录及网络审计。
#[cfg(test)]
extern crate self as magumu_model;
mod attachments;
pub mod calculation;
pub mod credentials;
pub mod discovery;
pub mod edge;
pub mod failover;
mod failure;
pub mod input_feedback;
pub mod model_catalog;
mod model_diagnostics;
pub mod model_selection;
mod model_timeouts;
pub mod network_audit;
mod projection;
pub mod prompt_cache;
pub mod retry;
pub mod retry_failure;
pub mod service;
pub mod settings;
mod transport;

use Failure as Error;
use composition_host::Application;
pub use failure::Failure;
pub use model_timeouts::{ModelTimeoutPhase, ModelTimeouts};
pub use network_audit::{AuditLink, TaggedId};
pub use prompt_cache::{ModelUsage, PromptCacheConfig};
pub use retry_failure::RetryFailure;
pub use service::{Factory, FactoryClient};
pub use settings::{
    Capabilities, Descriptor, ModelSettings, ProviderSettings, RetryPolicy,
    RetryRule,
};
/// 模型领域结果，失败值使用保留固定分类与结构化详情的 [`Failure`]。
pub type Result<T> = std::result::Result<T, Failure>;
use magumu_agent::content::ImageRef;

/// 诊断与有界缓存共用的UTC毫秒时钟。
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

/// HTTP连接输入保持私有，公共配置只有settings中的唯一字段声明。
struct HttpModelSettings {
    name: String,
    endpoint: String,
    model: String,
    api_key_env: Option<String>,
    api_key: Option<credentials::CredentialSource>,
    timeouts: ModelTimeouts,
}

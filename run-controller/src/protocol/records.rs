use super::*;
use crate::components::adapter::{Capabilities, Descriptor, OpenRequest};
identity_field!(
    crate::discovery::DiscoverySettings,
    crate::credentials::CredentialSource,
    crate::credentials::CredentialFailure,
    Message,
    ToolSpec,
);
wire_struct!(provider, ProviderConfig, "agent.provider_config", version = 4, {
    name: String, adapter: String, adapter_version: u32, endpoint: String,
    api_key_env: Option<String>, timeouts: ModelTimeouts, retry: RetryPolicy,
    api_key: Option<crate::credentials::CredentialSource>,
    max_concurrent: usize, options: serde_json::Value,
    discovery: Option<crate::discovery::DiscoverySettings>,
    models: Vec<ModelConfig>,
});
wire_struct!(model_config, ModelConfig, "agent.model_config", version = 4, {
    prompt_file: Option<PathBuf>, tools: Option<bool>,
    thinking_levels: Option<Vec<magumu_knowledge::Thinking>>,
    input_modalities: Option<Vec<String>>,
    name: String, model: String, context_length: usize,
    max_output_tokens: Option<usize>, output_limit: Option<usize>,
    output_reserve: Option<usize>, parameters: serde_json::Value,
});
wire_struct!(retry_policy, RetryPolicy, "agent.retry_policy", version = 4, {
    failover: Vec<String>, max_attempts: Option<u64>, initial_delay_ms: u64,
    max_delay_ms: u64, statuses: Vec<u16>, transport_errors: bool,
    rules: Vec<RetryRule>,
});
wire_struct!(retry_rule, RetryRule, "agent.retry_rule", version = 2, {
    id: String, http_status: Option<Vec<u16>>, code: Option<Vec<String>>,
    message_regex: Option<String>, max_attempts: Option<Option<u64>>,
    initial_delay_ms: Option<u64>, max_delay_ms: Option<u64>,
});
wire_struct!(model_timeouts, ModelTimeouts, "agent.model_timeouts", {
    connect_ms: Option<u64>, response_headers_ms: Option<u64>,
    read_idle_ms: Option<u64>,
});
wire_struct!(open_request, OpenRequest, "agent.adapter_open", version = 4, {
    provider: ProviderConfig, model: ModelConfig,
});
wire_struct!(descriptor, Descriptor, "agent.adapter_descriptor", {
    capabilities: Capabilities, options: serde_json::Value,
    parameters: serde_json::Value,
});
wire_struct!(capabilities, Capabilities, "agent.adapter_capabilities",
    version = 2, {
    thinking: Vec<magumu_knowledge::Thinking>, input: Vec<String>, tools: bool,
    token_count: crate::components::adapter::TokenCounting,
    authentication: Vec<String>,
});

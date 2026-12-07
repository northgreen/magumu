use crate::{ModelConfig, ProviderConfig};
use magumu_knowledge::Thinking as Old;
use magumu_model::settings::ThinkingMetadata as T;

pub(crate) fn descriptor(
    value: magumu_model::Descriptor,
) -> crate::components::adapter::Descriptor {
    use crate::components::adapter::{Capabilities, Descriptor, TokenCounting};
    Descriptor { options: value.options, parameters: value.parameters, capabilities: Capabilities {
        thinking: value.capabilities.thinking.into_iter().map(old_thinking).collect(),
        input: value.capabilities.input, tools: value.capabilities.tools,
        authentication: value.capabilities.authentication,
        token_count: match value.capabilities.token_count {
            magumu_model::settings::descriptor::TokenCounting::Conservative => TokenCounting::Conservative,
            magumu_model::settings::descriptor::TokenCounting::Exact => TokenCounting::Exact,
        },
    } }
}
pub(crate) fn neutral_descriptor(
    value: crate::components::adapter::Descriptor,
) -> magumu_model::Descriptor {
    use crate::components::adapter::TokenCounting;
    magumu_model::Descriptor { options: value.options, parameters: value.parameters, capabilities: magumu_model::Capabilities {
        thinking: value.capabilities.thinking.into_iter().map(thinking).collect(),
        input: value.capabilities.input, tools: value.capabilities.tools,
        authentication: value.capabilities.authentication,
        token_count: match value.capabilities.token_count {
            TokenCounting::Conservative => magumu_model::settings::descriptor::TokenCounting::Conservative,
            TokenCounting::Exact => magumu_model::settings::descriptor::TokenCounting::Exact,
        },
    } }
}

pub(crate) fn thinking(value: Old) -> T {
    match value {
        Old::Off => T::Off,
        Old::Minimal => T::Minimal,
        Old::Low => T::Low,
        Old::Medium => T::Medium,
        Old::High => T::High,
    }
}
pub(crate) fn old_thinking(value: T) -> Old {
    match value {
        T::Off => Old::Off,
        T::Minimal => Old::Minimal,
        T::Low => Old::Low,
        T::Medium => Old::Medium,
        T::High => Old::High,
    }
}
pub(crate) fn credential(
    value: crate::credentials::CredentialSource,
) -> magumu_model::credentials::CredentialSource {
    use crate::credentials::CredentialSource as Old;
    use magumu_model::credentials::{CredentialCommand, CredentialSource};
    match value {
        Old::Literal(value) => CredentialSource::Literal(value),
        Old::Command(value) => CredentialSource::Command(CredentialCommand {
            argv: value.argv,
            timeout_ms: value.timeout_ms,
        }),
    }
}
pub(crate) fn old_credential(
    value: magumu_model::credentials::CredentialSource,
) -> crate::credentials::CredentialSource {
    use crate::credentials::{CredentialCommand, CredentialSource};
    use magumu_model::credentials::CredentialSource as New;
    match value {
        New::Literal(value) => CredentialSource::Literal(value),
        New::Command(value) => CredentialSource::Command(CredentialCommand {
            argv: value.argv,
            timeout_ms: value.timeout_ms,
        }),
    }
}

impl From<ModelConfig> for magumu_model::ModelSettings {
    fn from(value: ModelConfig) -> Self {
        Self {
            prompt_file: value.prompt_file,
            tools: value.tools,
            thinking_levels: value
                .thinking_levels
                .map(|values| values.into_iter().map(thinking).collect()),
            input_modalities: value.input_modalities,
            name: value.name,
            model: value.model,
            context_length: value.context_length,
            max_output_tokens: value.max_output_tokens,
            output_limit: value.output_limit,
            output_reserve: value.output_reserve,
            parameters: value.parameters,
        }
    }
}
impl From<magumu_model::ModelSettings> for ModelConfig {
    fn from(value: magumu_model::ModelSettings) -> Self {
        Self {
            prompt_file: value.prompt_file,
            tools: value.tools,
            thinking_levels: value
                .thinking_levels
                .map(|values| values.into_iter().map(old_thinking).collect()),
            input_modalities: value.input_modalities,
            name: value.name,
            model: value.model,
            context_length: value.context_length,
            max_output_tokens: value.max_output_tokens,
            output_limit: value.output_limit,
            output_reserve: value.output_reserve,
            parameters: value.parameters,
        }
    }
}

impl From<ProviderConfig> for magumu_model::ProviderSettings {
    fn from(value: ProviderConfig) -> Self {
        Self {
            name: value.name,
            adapter: value.adapter,
            adapter_version: value.adapter_version,
            endpoint: value.endpoint,
            api_key_env: value.api_key_env,
            api_key: value.api_key.map(credential),
            timeouts: magumu_model::ModelTimeouts {
                connect_ms: value.timeouts.connect_ms,
                response_headers_ms: value.timeouts.response_headers_ms,
                read_idle_ms: value.timeouts.read_idle_ms,
            },
            retry: value.retry.into(),
            max_concurrent: value.max_concurrent,
            options: value.options,
            discovery: value.discovery.map(Into::into),
            models: value.models.into_iter().map(Into::into).collect(),
        }
    }
}
impl From<magumu_model::ProviderSettings> for ProviderConfig {
    fn from(value: magumu_model::ProviderSettings) -> Self {
        Self {
            name: value.name,
            adapter: value.adapter,
            adapter_version: value.adapter_version,
            endpoint: value.endpoint,
            api_key_env: value.api_key_env,
            api_key: value.api_key.map(old_credential),
            timeouts: crate::ModelTimeouts {
                connect_ms: value.timeouts.connect_ms,
                response_headers_ms: value.timeouts.response_headers_ms,
                read_idle_ms: value.timeouts.read_idle_ms,
            },
            retry: value.retry.into(),
            max_concurrent: value.max_concurrent,
            options: value.options,
            discovery: value.discovery.map(Into::into),
            models: value.models.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<crate::RetryPolicy> for magumu_model::RetryPolicy {
    fn from(value: crate::RetryPolicy) -> Self {
        Self {
            failover: value.failover,
            max_attempts: value.max_attempts,
            initial_delay_ms: value.initial_delay_ms,
            max_delay_ms: value.max_delay_ms,
            statuses: value.statuses,
            transport_errors: value.transport_errors,
            rules: value.rules.into_iter().map(Into::into).collect(),
        }
    }
}
impl From<magumu_model::RetryPolicy> for crate::RetryPolicy {
    fn from(value: magumu_model::RetryPolicy) -> Self {
        Self {
            failover: value.failover,
            max_attempts: value.max_attempts,
            initial_delay_ms: value.initial_delay_ms,
            max_delay_ms: value.max_delay_ms,
            statuses: value.statuses,
            transport_errors: value.transport_errors,
            rules: value.rules.into_iter().map(Into::into).collect(),
        }
    }
}
impl From<crate::RetryRule> for magumu_model::RetryRule {
    fn from(value: crate::RetryRule) -> Self {
        Self {
            id: value.id,
            http_status: value.http_status,
            code: value.code,
            message_regex: value.message_regex,
            max_attempts: value.max_attempts,
            initial_delay_ms: value.initial_delay_ms,
            max_delay_ms: value.max_delay_ms,
        }
    }
}
impl From<magumu_model::RetryRule> for crate::RetryRule {
    fn from(value: magumu_model::RetryRule) -> Self {
        Self {
            id: value.id,
            http_status: value.http_status,
            code: value.code,
            message_regex: value.message_regex,
            max_attempts: value.max_attempts,
            initial_delay_ms: value.initial_delay_ms,
            max_delay_ms: value.max_delay_ms,
        }
    }
}
impl From<crate::discovery::DiscoverySettings>
    for magumu_model::discovery::DiscoverySettings
{
    fn from(value: crate::discovery::DiscoverySettings) -> Self {
        Self {
            endpoint: value.endpoint,
            max_bytes: value.max_bytes,
            max_entries: value.max_entries,
            max_pages: value.max_pages,
        }
    }
}
impl From<magumu_model::discovery::DiscoverySettings>
    for crate::discovery::DiscoverySettings
{
    fn from(value: magumu_model::discovery::DiscoverySettings) -> Self {
        Self {
            endpoint: value.endpoint,
            max_bytes: value.max_bytes,
            max_entries: value.max_entries,
            max_pages: value.max_pages,
        }
    }
}

impl From<crate::discovery::Candidates>
    for magumu_model::discovery::Candidates
{
    fn from(value: crate::discovery::Candidates) -> Self {
        Self {
            pages: value.pages,
            models: value
                .models
                .into_iter()
                .map(|value| magumu_model::discovery::Candidate {
                    id: value.id,
                })
                .collect(),
        }
    }
}
impl From<magumu_model::discovery::Candidates>
    for crate::discovery::Candidates
{
    fn from(value: magumu_model::discovery::Candidates) -> Self {
        Self {
            pages: value.pages,
            models: value
                .models
                .into_iter()
                .map(|value| crate::discovery::Candidate { id: value.id })
                .collect(),
        }
    }
}

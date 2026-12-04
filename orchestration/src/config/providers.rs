//! 旧业务wire投影；JSONC默认值、Schema和约束由model::settings唯一持有。
use crate::{ModelTimeouts, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    from = "magumu_model::ProviderSettings",
    into = "magumu_model::ProviderSettings"
)]
pub struct ProviderConfig {
    pub name: String,
    pub adapter: String,
    pub adapter_version: u32,
    pub endpoint: String,
    pub api_key_env: Option<String>,
    pub api_key: Option<crate::credentials::CredentialSource>,
    pub timeouts: ModelTimeouts,
    pub retry: RetryPolicy,
    pub max_concurrent: usize,
    pub options: serde_json::Value,
    pub discovery: Option<crate::discovery::DiscoverySettings>,
    pub models: Vec<ModelConfig>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    from = "magumu_model::ModelSettings",
    into = "magumu_model::ModelSettings"
)]
pub struct ModelConfig {
    pub prompt_file: Option<std::path::PathBuf>,
    pub tools: Option<bool>,
    pub thinking_levels: Option<Vec<magumu_knowledge::Thinking>>,
    pub input_modalities: Option<Vec<String>>,
    pub name: String,
    pub model: String,
    pub context_length: usize,
    pub max_output_tokens: Option<usize>,
    pub output_limit: Option<usize>,
    pub output_reserve: Option<usize>,
    pub parameters: serde_json::Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "magumu_model::RetryPolicy", into = "magumu_model::RetryPolicy")]
pub struct RetryPolicy {
    pub failover: Vec<String>,
    pub max_attempts: Option<u64>,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub statuses: Vec<u16>,
    pub transport_errors: bool,
    pub rules: Vec<super::retry::RetryRule>,
}

macro_rules! settings_schema {
    ($old:ty, $new:ty) => {
        impl schemars::JsonSchema for $old {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                <$new as schemars::JsonSchema>::schema_name()
            }
            fn json_schema(
                generator: &mut schemars::SchemaGenerator,
            ) -> schemars::Schema {
                <$new as schemars::JsonSchema>::json_schema(generator)
            }
        }
    };
}
settings_schema!(ProviderConfig, magumu_model::ProviderSettings);
settings_schema!(ModelConfig, magumu_model::ModelSettings);
settings_schema!(RetryPolicy, magumu_model::RetryPolicy);

impl Default for RetryPolicy {
    fn default() -> Self {
        magumu_model::RetryPolicy::default().into()
    }
}
impl ModelConfig {
    pub fn output_reserve(&self) -> usize {
        magumu_model::ModelSettings::from(self.clone()).output_reserve()
    }
    pub fn output_limit(&self) -> Option<usize> {
        magumu_model::ModelSettings::from(self.clone()).output_limit()
    }
    pub fn validate(&self) -> Result<()> {
        magumu_model::ModelSettings::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
}
impl ProviderConfig {
    pub fn validate(&self) -> Result<()> {
        magumu_model::ProviderSettings::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
    pub fn model_id(&self, model: &ModelConfig) -> String {
        format!("{}/{}", self.name, model.name)
    }
}
pub(crate) fn validate(providers: &[ProviderConfig]) -> Result<()> {
    magumu_model::settings::validate(
        &providers
            .iter()
            .cloned()
            .map(Into::into)
            .collect::<Vec<_>>(),
    )
    .map_err(Into::into)
}

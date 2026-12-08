//! JSONC字段及Schema的唯一声明；外围wire按这些类型逐项投影。
pub mod descriptor;
mod document;
mod providers;
pub(crate) mod retry;
mod thinking;
use crate::{Error, Result};
pub use descriptor::{Capabilities, Descriptor};
pub use providers::{ModelSettings, ProviderSettings, RetryPolicy, validate};
pub use retry::RetryRule;
pub use thinking::ThinkingMetadata;

/// 文本入口先检查JSONC重复键，再进行模型声明解析。
pub fn parse_document(text: &str) -> Result<serde_json::Value> {
    composition_config::ParsedDocument::parse(text)
        .map(|document| document.into_value())
        .map_err(|error| Error::Configuration(error.to_string()))
}

/// 独立Provider入口，与应用聚合Schema消费同一字段声明。
pub fn parse_provider(text: &str) -> Result<ProviderSettings> {
    let provider: ProviderSettings =
        serde_json::from_value(parse_document(text)?).map_err(|_| {
            Error::Configuration("Provider字段或类型无效".into())
        })?;
    provider.validate()?;
    Ok(provider)
}

/// 聚合器直接引用领域Schema，避免复制默认值与字段限制。
pub fn provider_schema() -> schemars::Schema {
    schemars::schema_for!(ProviderSettings)
}

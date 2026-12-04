//! 旧重试规则wire；解析、默认值和Schema归model::settings。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(from = "magumu_model::RetryRule", into = "magumu_model::RetryRule")]
pub struct RetryRule {
    pub id: String,
    pub http_status: Option<Vec<u16>>,
    pub code: Option<Vec<String>>,
    pub message_regex: Option<String>,
    pub max_attempts: Option<Option<u64>>,
    pub initial_delay_ms: Option<u64>,
    pub max_delay_ms: Option<u64>,
}
impl schemars::JsonSchema for RetryRule {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "RetryRule".into()
    }
    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        <magumu_model::RetryRule as schemars::JsonSchema>::json_schema(
            generator,
        )
    }
}

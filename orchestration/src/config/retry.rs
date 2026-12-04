//! 旧重试规则wire；解析、默认值和Schema归model::settings。
/// 首事件前按顺序匹配的重试覆盖规则；已声明条件按 AND 组合，首条命中生效。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(from = "magumu_model::RetryRule", into = "magumu_model::RetryRule")]
pub struct RetryRule {
    /// 稳定规则 ID，1..=64 字节，限 ASCII 字母、数字、下划线和短横线。
    pub id: String,
    /// HTTP 状态集合；None 使此条件中立，401/403 始终禁止重试。
    pub http_status: Option<Vec<u16>>,
    /// 供应商 error.code 的精确匹配集合；None 使此条件中立。
    pub code: Option<Vec<String>>,
    /// 匹配有界且已隐藏凭据的 error.message；正则在配置阶段编译。
    pub message_regex: Option<String>,
    /// 包含首次的尝试数：None 继承，Some(None) 对应 null 无限，
    /// Some(Some(n)) 用正整数限制次数；零值非法。
    pub max_attempts: Option<Option<u64>>,
    /// 首次退避的正整数毫秒数；None 继承供应商策略，须小于或等于有效退避上限。
    pub initial_delay_ms: Option<u64>,
    /// 退避上限毫秒数，最大 3_600_000；None 继承，Retry-After 同样受其约束。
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

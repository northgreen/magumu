use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

pub trait Clock {
    fn now_ms(&self) -> u64;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as u64
    }
}
/// 持久化配置严格拒绝未知字段；token与微货币额度为不同字段
#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[serde(deny_unknown_fields)]
#[component_value(name = "knowledge.maintenance_config", version = 1)]
pub struct MaintenanceConfig {
    pub enabled: bool,
    pub model: String,
    pub schedule_ms: u64,
    pub lease_ms: u64,
    pub window_ms: u64,
    pub max_request_tokens: u64,
    pub window_tokens: u64,
    pub window_money_micros: Option<u64>,
    /// 每百万token的微货币单位；按输入、输出、推理、缓存中的最高报价预留
    pub price_per_million_micros: Option<u64>,
}
impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: String::new(),
            schedule_ms: 3_600_000,
            lease_ms: 120_000,
            window_ms: 86_400_000,
            max_request_tokens: 4096,
            window_tokens: 65_536,
            window_money_micros: None,
            price_per_million_micros: None,
        }
    }
}
impl MaintenanceConfig {
    pub fn parse_json(text: &str) -> Result<Self> {
        let config: Self = serde_json::from_str(text)?;
        validate_config(&config)?;
        Ok(config)
    }
}
pub(crate) fn validate_config(config: &MaintenanceConfig) -> Result<()> {
    const YEAR_MS: u64 = 366 * 24 * 60 * 60 * 1000;
    if !(1..=YEAR_MS).contains(&config.schedule_ms)
        || !(3..=YEAR_MS).contains(&config.lease_ms)
        || !(1..=YEAR_MS).contains(&config.window_ms)
        || config.max_request_tokens == 0
        || config.window_tokens < config.max_request_tokens
        || config.window_tokens > i64::MAX as u64
        || config
            .window_money_micros
            .is_some_and(|limit| limit > i64::MAX as u64)
        || (config.enabled && config.model.is_empty())
    {
        return Err(Error::Invalid("维护时间窗、模型或token限额无效".into()));
    }
    if config.window_money_micros.is_some() && config.price_per_million_micros.is_none() {
        return Err(Error::UnknownPrice);
    }
    Ok(())
}

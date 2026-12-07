//! 维护的严格配置与可替换时钟；总开关默认关闭，构造不发起模型请求
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

/// 为租约、费用窗口和条件调度提供同一毫秒时间轴
pub trait Clock {
    /// 当前 Unix 毫秒；测试可注入可控时钟，不由模型提供时间
    fn now_ms(&self) -> u64;
}
/// 生产系统时钟，限制在 SQLite 有符号整数的可表示范围内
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
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "knowledge.maintenance_config", version = 3)]
pub struct MaintenanceConfig {
    /// Dreamer默认路由与各任务覆盖；总费用开关enabled默认关闭。
    #[serde(default)]
    pub task_models: TaskModels,
    /// 维护总开关，默认 false
    pub enabled: bool,
    /// 每类工作独立开关
    #[serde(default)]
    pub jobs: MaintenanceJobs,
    /// 缺省维护模型身份；逐任务均显式指定时可为空。
    /// 免费条件检查没有模型调用，条件依赖由 validate_config 核对。
    pub model: String,
    /// 两条调度通道各自的周期，单位毫秒
    #[schemars(range(min = 1, max = YEAR_MS))]
    pub schedule_ms: u64,
    /// 租约时长，心跳间隔为其三分之一
    #[schemars(range(min = 3, max = YEAR_MS))]
    pub lease_ms: u64,
    /// 费用预留桶的毫秒窗口
    #[schemars(range(min = 1, max = YEAR_MS))]
    pub window_ms: u64,
    /// 单次发起前预留的 token 总量
    #[schemars(range(min = 1, max = SQLITE_MAX))]
    pub max_request_tokens: u64,
    /// 窗口内所有请求的 token 预留硬上限；须不少于 max_request_tokens，
    /// 跨字段关系由 validate_config 校验
    #[schemars(range(min = 1, max = SQLITE_MAX))]
    pub window_tokens: u64,
    /// 窗口内微货币预留上限，None 不检查货币额度；有值时必须提供报价，
    /// 此依赖由 validate_config 校验
    #[schemars(range(max = SQLITE_MAX))]
    pub window_money_micros: Option<u64>,
    /// 每百万token的微货币单位；按输入、输出、推理、缓存中的最高报价预留
    pub price_per_million_micros: Option<u64>,
}
impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            task_models: TaskModels::default(),
            enabled: false,
            jobs: MaintenanceJobs::default(),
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
    /// 免费条件检查不要求装配付费模型。
    pub fn needs_model(&self) -> bool {
        self.jobs.verify
            || self.jobs.deduplicate
            || self.jobs.extract_primer
            || self.jobs.historian
    }
    /// 解析严格 JSON 并校验时间、额度和模型约束
    ///
    /// 未知字段/错类型/边界错误为 Invalid，缺失限额所需报价为 UnknownPrice
    pub fn parse_json(text: &str) -> Result<Self> {
        let config: Self = serde_json::from_str(text)?;
        config.validate()?;
        Ok(config)
    }

    /// 校验已有配置的时间窗、预算和模型路由，供进程内装配复用。
    ///
    /// 返回与 JSON 入口相同的语义错误；文本字段检查仍由读取边界负责。
    pub fn validate(&self) -> Result<()> {
        validate_config(self)
    }
}
const YEAR_MS: u64 = 366 * 24 * 60 * 60 * 1000;
const SQLITE_MAX: u64 = i64::MAX as u64;

pub(crate) fn validate_config(config: &MaintenanceConfig) -> Result<()> {
    if !(1..=YEAR_MS).contains(&config.schedule_ms)
        || !(3..=YEAR_MS).contains(&config.lease_ms)
        || !(1..=YEAR_MS).contains(&config.window_ms)
        || config.max_request_tokens == 0
        || config.window_tokens < config.max_request_tokens
        || config.window_tokens > SQLITE_MAX
        || config
            .window_money_micros
            .is_some_and(|limit| limit > SQLITE_MAX)
    {
        return Err(Error::Invalid("维护时间窗、模型或token限额无效".into()));
    }
    if config.window_money_micros.is_some()
        && config.price_per_million_micros.is_none()
    {
        return Err(Error::UnknownPrice);
    }
    for route in [
        &config.task_models.dreamer,
        &config.task_models.verify,
        &config.task_models.deduplicate,
        &config.task_models.extract_primer,
        &config.task_models.historian,
    ] {
        route.candidates("__inherited__")?;
    }
    for kind in [
        JobKind::Verify,
        JobKind::Deduplicate,
        JobKind::ExtractPrimer,
        JobKind::Historian,
    ] {
        if config.enabled && config.jobs.enabled(&kind) {
            config.task_models.route(&kind).candidates(&config.model)?;
        }
    }
    Ok(())
}

/// 总开关仍默认关闭；启用后可单独停用每项工作，未知字段和非bool拒绝。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[component_value(name = "knowledge.maintenance_jobs", version = 1)]
pub struct MaintenanceJobs {
    /// 检查事实证据
    pub verify: bool,
    /// 合并重复事实
    pub deduplicate: bool,
    /// 提炼可复用问答
    pub extract_primer: bool,
    /// 免费检查外部意图条件
    pub evaluate_notes: bool,
    /// 显式闭合历史摘要
    pub historian: bool,
}
impl Default for MaintenanceJobs {
    fn default() -> Self {
        Self {
            verify: true,
            deduplicate: true,
            extract_primer: true,
            evaluate_notes: true,
            historian: true,
        }
    }
}
impl MaintenanceJobs {
    /// 查询单项开关；调用方还须检查 MaintenanceConfig.enabled
    pub fn enabled(&self, kind: &JobKind) -> bool {
        match kind {
            JobKind::Verify => self.verify,
            JobKind::Deduplicate => self.deduplicate,
            JobKind::ExtractPrimer => self.extract_primer,
            JobKind::EvaluateNotes => self.evaluate_notes,
            JobKind::Historian => self.historian,
        }
    }
}

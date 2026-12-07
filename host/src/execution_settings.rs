//! 统一执行预算；配置在边界严格解析，应用和执行域共享同一声明。
use composition_compat::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

/// 固定工作域及受理预算；所有数值都必须为正整数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutionSettings {
    /// 固定工作线程数，范围1到64。
    #[serde(deserialize_with = "thread_limit")]
    #[schemars(range(min = 1, max = 64))]
    pub workers: usize,
    /// 全应用CPU作业并发上限，范围1到64。
    #[serde(deserialize_with = "thread_limit")]
    #[schemars(range(min = 1, max = 64))]
    pub cpu_concurrency: usize,
    /// 单域待受理队列项数，范围1到65536。
    #[serde(deserialize_with = "queue_limit")]
    #[schemars(range(min = 1, max = 65536))]
    pub queue_capacity: usize,
    /// 单域有界受理等待者数，范围1到65536。
    #[serde(deserialize_with = "queue_limit")]
    #[schemars(range(min = 1, max = 65536))]
    pub max_waiters: usize,
    /// 单域受理负载字节上限，范围1到64MiB。
    #[serde(deserialize_with = "payload_limit")]
    #[schemars(range(min = 1, max = 67108864))]
    pub max_payload_bytes: usize,
}
impl Default for ExecutionSettings {
    fn default() -> Self {
        let domains = composition_compat::WorkerSettings::default();
        Self {
            workers: domains.workers,
            cpu_concurrency: domains.workers,
            queue_capacity: domains.queue_capacity,
            max_waiters: domains.max_waiters,
            max_payload_bytes: domains.max_payload_bytes,
        }
    }
}
impl ExecutionSettings {
    /// 校验程序直接构造的预算；配置反序列化时执行相同范围检查。
    pub fn validate(&self) -> Result<()> {
        for (name, value, maximum) in [
            ("workers", self.workers, 64),
            ("cpu_concurrency", self.cpu_concurrency, 64),
            ("queue_capacity", self.queue_capacity, 65536),
            ("max_waiters", self.max_waiters, 65536),
            (
                "max_payload_bytes",
                self.max_payload_bytes,
                64 * 1024 * 1024,
            ),
        ] {
            if !(1..=maximum).contains(&value) {
                return Err(Error::InvalidDefinition(format!(
                    "执行预算{name}必须位于1到{maximum}，实际为{value}"
                )));
            }
        }
        Ok(())
    }
}
fn bounded<'de, D: Deserializer<'de>, const MAXIMUM: usize>(
    deserializer: D,
) -> std::result::Result<usize, D::Error> {
    let value = usize::deserialize(deserializer)?;
    if !(1..=MAXIMUM).contains(&value) {
        return Err(D::Error::custom(format!(
            "执行预算必须位于1到{MAXIMUM}，实际为{value}"
        )));
    }
    Ok(value)
}
fn thread_limit<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<usize, D::Error> {
    bounded::<D, 64>(deserializer)
}
fn queue_limit<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<usize, D::Error> {
    bounded::<D, 65536>(deserializer)
}
fn payload_limit<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<usize, D::Error> {
    bounded::<D, { 64 * 1024 * 1024 }>(deserializer)
}

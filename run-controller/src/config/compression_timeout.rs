//! 自动压缩候选的毫秒时限边界，解析与 Schema 共用平台上限。
use crate::{Error, Result};
use std::result::Result as ParseResult;
use std::time::{Duration, Instant};

pub(super) fn default_limit() -> Option<u64> {
    Some(30_000)
}

fn maximum_ms() -> u64 {
    static MAXIMUM: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MAXIMUM.get_or_init(|| {
        let now = Instant::now();
        let mut low = 0u64;
        let mut high = u64::MAX;
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if now.checked_add(Duration::from_millis(middle)).is_some() {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        low
    })
}

pub(super) fn validate(limit: Option<u64>) -> Result<()> {
    if let Some(ms) = limit
        && (ms == 0 || ms > maximum_ms())
    {
        return Err(Error::Configuration(
            "compression_timeout_ms须为可表示的正整数毫秒或null".into(),
        ));
    }
    Ok(())
}

pub(super) fn parse<'de, D>(de: D) -> ParseResult<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::{Deserialize, de::Error};
    let number = Option::<serde_json::Number>::deserialize(de)?;
    let limit = number
        .map(|number| {
            if let Some(ms) = number.as_u64() {
                return Ok(ms);
            }
            // JSON Schema按数值判断整数，兼容30000.0及3e4这样的整数表示。
            let value = number.as_f64().ok_or_else(|| {
                D::Error::custom("compression_timeout_ms须为整数毫秒")
            })?;
            if value < 0.0 || value.fract() != 0.0 {
                return Err(D::Error::custom(
                    "compression_timeout_ms须为整数毫秒",
                ));
            }
            u64::try_from(value as u128).map_err(D::Error::custom)
        })
        .transpose()?;
    validate(limit).map_err(D::Error::custom)?;
    Ok(limit)
}

pub(super) fn schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "minimum": 1,
        "maximum": maximum_ms()
    })
}

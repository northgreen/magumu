//! Pi原始字段到强类型目录记录的纯映射；错误只报字段名，不回显输入值。
use super::{ImportedRow, invalid};
use magumu_run_controller::{
    Result,
    model_catalog::{Entry, Metadata, Price},
};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub(super) fn entry(row: ImportedRow) -> Result<Entry> {
    let value = row.value;
    Ok(Entry {
        provider: row.provider,
        model: value["id"]
            .as_str()
            .ok_or_else(|| invalid("id缺失"))?
            .into(),
        name: optional(&value, "name")?,
        source: row.source,
        field_sources: row.field_sources,
        metadata: Metadata {
            thinking_levels: None,
            context_length: number(&value, "contextWindow")?,
            max_output_tokens: number(&value, "maxTokens")?,
            input_modalities: optional(&value, "input")?,
            reasoning: optional(&value, "reasoning")?,
            tools: optional(&value, "tools")?,
            cache: optional(&value, "cache")?,
            price: price(&value)?,
        },
    })
}
fn optional<T: DeserializeOwned>(
    value: &Value,
    key: &str,
) -> Result<Option<T>> {
    value
        .get(key)
        .map(|value| {
            serde_json::from_value(value.clone())
                .map_err(|_| invalid(&format!("Pi元数据{key}类型无效")))
        })
        .transpose()
}
fn number(value: &Value, key: &str) -> Result<Option<usize>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| invalid(&format!("Pi {key}须为整数"))),
    }
}
fn price(value: &Value) -> Result<Option<Price>> {
    let Some(cost) = value.get("cost").filter(|cost| {
        cost.is_object()
            && cost.get("tiers").is_none()
            && cost.get("currency").is_none()
            && cost.get("unit").is_none()
    }) else {
        return Ok(None);
    };
    // 只有Pi标准USD/百万token固定报价可以映射，复杂报价保留未知。
    let amount = |key| -> Result<Option<f64>> {
        cost.get(key)
            .filter(|v| !v.is_null())
            .map(|value| {
                value.as_f64().ok_or_else(|| invalid("Pi价格须为数字"))
            })
            .transpose()
    };
    Ok(Some(Price {
        input_usd_per_million: amount("input")?,
        output_usd_per_million: amount("output")?,
        cache_read_usd_per_million: amount("cacheRead")?,
        cache_write_usd_per_million: amount("cacheWrite")?,
    }))
}

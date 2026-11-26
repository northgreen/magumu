//! Pi字段到可移植字段来源的映射，覆盖只标记实际出现的字段。
use serde_json::Value;
use std::collections::BTreeMap;
pub(super) fn fields(value: &Value, source: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for (pi, portable) in [
        ("contextWindow", "context_length"),
        ("maxTokens", "max_output_tokens"),
        ("input", "input_modalities"),
        ("tools", "tools"),
        ("reasoning", "reasoning"),
        ("cache", "cache"),
    ] {
        if value.get(pi).is_some() {
            fields.insert(portable.into(), source.into());
        }
    }
    if let Some(cost) = value.get("cost") {
        fields.insert("price".into(), source.into());
        for (pi, portable) in [
            ("input", "input_usd_per_million"),
            ("output", "output_usd_per_million"),
            ("cacheRead", "cache_read_usd_per_million"),
            ("cacheWrite", "cache_write_usd_per_million"),
        ] {
            if cost.get(pi).is_some() {
                fields.insert(format!("price.{portable}"), source.into());
            }
        }
    }
    fields
}

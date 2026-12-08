//! 注册与调用边缘的Schema校验；子集和显式2020-12方言分别处理。
//! 明确支持的 JSON Schema 2020-12 子集；注册时对未知约束报错
use crate::{Error, Result};
use serde_json::Value;
mod standard;

/// 在注册边缘检查 Schema 声明，拒绝未知约束与无效配置。
/// 显式 2020-12 方言交给标准编译器，其余声明按有界子集校验。
pub fn check_schema(schema: &Value) -> Result<()> {
    if standard::selected(schema) {
        return standard::compile(schema).map(|_| ());
    }
    check_subset(schema, 0)
}
fn configuration(message: impl Into<String>) -> Error {
    Error::Configuration(message.into())
}
fn check_subset(schema: &Value, depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(configuration("schema nesting exceeds 64"));
    }
    let obj = schema
        .as_object()
        .ok_or_else(|| configuration("schema must be an object"))?;
    for key in obj.keys() {
        if ![
            "$schema",
            "type",
            "description",
            "examples",
            "properties",
            "required",
            "additionalProperties",
            "items",
            "enum",
            "minimum",
            "maximum",
            "minLength",
            "maxLength",
            "minItems",
            "maxItems",
        ]
        .contains(&key.as_str())
        {
            return Err(configuration(format!(
                "unsupported schema keyword {key}"
            )));
        }
    }
    if obj.get("$schema").is_some_and(|value| {
        value != "https://json-schema.org/draft/2020-12/schema"
    }) {
        return Err(configuration("unsupported schema dialect"));
    }
    let ty = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| configuration("schema needs type"))?;
    if ![
        "object", "array", "string", "integer", "number", "boolean", "null",
    ]
    .contains(&ty)
    {
        return Err(configuration("invalid schema type"));
    }
    if obj
        .get("description")
        .is_some_and(|value| !value.is_string())
    {
        return Err(configuration("schema description must be string"));
    }
    if let Some(examples) = obj.get("examples") {
        let examples = examples
            .as_array()
            .ok_or_else(|| configuration("schema examples must be array"))?;
        for example in examples {
            validate_at(schema, example, "examples")
                .map_err(|_| configuration("invalid schema example"))?;
        }
    }
    for (key, allowed) in [
        ("properties", ty == "object"),
        ("required", ty == "object"),
        ("additionalProperties", ty == "object"),
        ("items", ty == "array"),
        ("minItems", ty == "array"),
        ("maxItems", ty == "array"),
        ("minLength", ty == "string"),
        ("maxLength", ty == "string"),
        ("minimum", ty == "number" || ty == "integer"),
        ("maximum", ty == "number" || ty == "integer"),
    ] {
        if !allowed && obj.contains_key(key) {
            return Err(configuration(format!(
                "{key} cannot constrain schema type {ty}"
            )));
        }
    }
    if let Some(properties) = obj.get("properties") {
        let properties = properties
            .as_object()
            .ok_or_else(|| configuration("properties must be object"))?;
        for child in properties.values() {
            check_subset(child, depth + 1)?;
        }
    }
    if let Some(items) = obj.get("items") {
        check_subset(items, depth + 1)?;
    }
    if let Some(required) = obj.get("required") {
        let mut seen = std::collections::BTreeSet::new();
        let fields = required
            .as_array()
            .ok_or_else(|| configuration("required must be array"))?;
        for field in fields {
            let field = field.as_str().ok_or_else(|| {
                configuration("required entries must be strings")
            })?;
            if !seen.insert(field)
                || obj.get("properties").and_then(|p| p.get(field)).is_none()
            {
                return Err(configuration(
                    "duplicate or undeclared required property",
                ));
            }
        }
    }
    if obj
        .get("additionalProperties")
        .is_some_and(|v| !v.is_boolean())
    {
        return Err(configuration("additionalProperties must be bool"));
    }
    for key in ["minimum", "maximum"] {
        if obj.get(key).is_some_and(|v| v.as_f64().is_none()) {
            return Err(configuration(format!("invalid {key}")));
        }
    }
    for key in ["minLength", "maxLength", "minItems", "maxItems"] {
        if obj.get(key).is_some_and(|v| v.as_u64().is_none()) {
            return Err(configuration(format!("invalid {key}")));
        }
    }
    if obj
        .get("enum")
        .is_some_and(|v| v.as_array().is_none_or(Vec::is_empty))
    {
        return Err(configuration("enum must be nonempty array"));
    }
    for (min, max) in [
        ("minimum", "maximum"),
        ("minLength", "maxLength"),
        ("minItems", "maxItems"),
    ] {
        if let (Some(a), Some(b)) = (
            obj.get(min).and_then(Value::as_f64),
            obj.get(max).and_then(Value::as_f64),
        ) && a > b
        {
            return Err(configuration("schema minimum exceeds maximum"));
        }
    }
    if let Some(values) = obj.get("enum").and_then(Value::as_array) {
        for (index, value) in values.iter().enumerate() {
            if values[..index].contains(value)
                || validate_at(schema, value, "enum").is_err()
            {
                return Err(configuration("duplicate or invalid enum entry"));
            }
        }
    }
    Ok(())
}

/// 按已接纳的 Schema 校验调用数据，违反约束时返回参数错误。
/// 子集的字符串长度以 Unicode 标量计数，数组长度以元素个数计数。
pub fn validate(schema: &Value, value: &Value) -> Result<()> {
    if standard::selected(schema) {
        return standard::validate(schema, value);
    }
    validate_at(schema, value, "$")
}
fn validate_at(s: &Value, v: &Value, path: &str) -> Result<()> {
    let fail =
        || Error::InvalidArguments(format!("value at {path} violates schema"));
    let valid = match s["type"].as_str() {
        Some("object") => v.is_object(),
        Some("array") => v.is_array(),
        Some("string") => v.is_string(),
        Some("integer") => v.is_i64() || v.is_u64(),
        Some("number") => v.is_number(),
        Some("boolean") => v.is_boolean(),
        Some("null") => v.is_null(),
        _ => false,
    };
    if !valid {
        return Err(fail());
    }
    if let Some(values) = s["enum"].as_array()
        && !values.contains(v)
    {
        return Err(fail());
    }
    if let Some(n) = v.as_f64()
        && (s["minimum"].as_f64().is_some_and(|min| n < min)
            || s["maximum"].as_f64().is_some_and(|max| n > max))
    {
        return Err(fail());
    }
    if let Some(text) = v.as_str() {
        let n = text.chars().count() as u64;
        if s["minLength"].as_u64().is_some_and(|min| n < min)
            || s["maxLength"].as_u64().is_some_and(|max| n > max)
        {
            return Err(fail());
        }
    }
    if let Some(items) = v.as_array() {
        let n = items.len() as u64;
        if s["minItems"].as_u64().is_some_and(|min| n < min)
            || s["maxItems"].as_u64().is_some_and(|max| n > max)
        {
            return Err(fail());
        }
        for (index, value) in items.iter().enumerate() {
            if let Some(schema) = s.get("items") {
                validate_at(schema, value, &format!("{path}[{index}]"))?;
            }
        }
    }
    if let Some(obj) = v.as_object() {
        if let Some(required) = s["required"].as_array() {
            for field in required {
                if !obj.contains_key(field.as_str().unwrap_or("")) {
                    return Err(fail());
                }
            }
        }
        for (name, value) in obj {
            if let Some(schema) = s["properties"].get(name) {
                validate_at(schema, value, &format!("{path}.{name}"))?;
            } else if s["additionalProperties"] == false {
                return Err(fail());
            }
        }
    }
    Ok(())
}

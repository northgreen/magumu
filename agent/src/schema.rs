//! 明确支持的 JSON Schema 2020-12 子集；未知约束在注册时拒绝而非忽略
use crate::{Error, Result};
use serde_json::Value;
mod standard;
/// 校验 schema 使用的类型、关键字和范围；未知或错配约束返回 Configuration
pub fn check_schema(schema: &Value) -> Result<()> {
    if standard::selected(schema) {
        return standard::compile(schema).map(|_| ());
    }
    let obj = schema.as_object().ok_or_else(|| {
        Error::Configuration("schema must be an object".into())
    })?;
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
            return Err(Error::Configuration(format!(
                "unsupported schema keyword {key}"
            )));
        }
    }
    if let Some(v) = obj.get("$schema")
        && v != "https://json-schema.org/draft/2020-12/schema"
    {
        return Err(Error::Configuration("unsupported schema dialect".into()));
    }
    let ty = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Configuration("schema needs type".into()))?;
    if ![
        "object", "array", "string", "integer", "number", "boolean", "null",
    ]
    .contains(&ty)
    {
        return Err(Error::Configuration("invalid schema type".into()));
    }
    if obj.get("description").is_some_and(|v| !v.is_string()) {
        return Err(Error::Configuration(
            "schema description must be string".into(),
        ));
    }
    if let Some(examples) = obj.get("examples") {
        let examples = examples.as_array().ok_or_else(|| {
            Error::Configuration("schema examples must be array".into())
        })?;
        for example in examples {
            validate_at(schema, example, "examples").map_err(|_| {
                Error::Configuration("invalid schema example".into())
            })?;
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
            return Err(Error::Configuration(format!(
                "{key} cannot constrain schema type {ty}"
            )));
        }
    }
    if let Some(properties) = obj.get("properties") {
        for s in properties
            .as_object()
            .ok_or_else(|| {
                Error::Configuration("properties must be object".into())
            })?
            .values()
        {
            check_schema(s)?;
        }
    }
    if let Some(items) = obj.get("items") {
        check_schema(items)?;
    }
    if let Some(required) = obj.get("required") {
        let mut seen = std::collections::BTreeSet::new();
        for field in required.as_array().ok_or_else(|| {
            Error::Configuration("required must be array".into())
        })? {
            let field = field.as_str().ok_or_else(|| {
                Error::Configuration("required entries must be strings".into())
            })?;
            if !seen.insert(field)
                || obj.get("properties").and_then(|p| p.get(field)).is_none()
            {
                return Err(Error::Configuration(
                    "duplicate or undeclared required property".into(),
                ));
            }
        }
    }
    if let Some(v) = obj.get("additionalProperties")
        && !v.is_boolean()
    {
        return Err(Error::Configuration(
            "additionalProperties must be bool".into(),
        ));
    }
    for key in ["minimum", "maximum"] {
        if obj.get(key).is_some_and(|v| v.as_f64().is_none()) {
            return Err(Error::Configuration(format!("invalid {key}")));
        }
    }
    for key in ["minLength", "maxLength", "minItems", "maxItems"] {
        if obj.get(key).is_some_and(|v| v.as_u64().is_none()) {
            return Err(Error::Configuration(format!("invalid {key}")));
        }
    }
    if obj
        .get("enum")
        .is_some_and(|v| v.as_array().is_none_or(Vec::is_empty))
    {
        return Err(Error::Configuration("enum must be nonempty array".into()));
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
            return Err(Error::Configuration(
                "schema minimum exceeds maximum".into(),
            ));
        }
    }
    if let Some(values) = obj.get("enum").and_then(Value::as_array) {
        for (index, value) in values.iter().enumerate() {
            if values[..index].contains(value)
                || validate_at(schema, value, "enum").is_err()
            {
                return Err(Error::Configuration(
                    "duplicate or invalid enum entry".into(),
                ));
            }
        }
    }
    Ok(())
}
/// 按声明方言检查工具参数；标准方言复用有界编译缓存，其余使用内置严格子集。
/// 违反约束时返回带字段路径的InvalidArguments，不把被拒绝的私有值写进错误。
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
        for (i, item) in items.iter().enumerate() {
            if let Some(schema) = s.get("items") {
                validate_at(schema, item, &format!("{path}[{i}]"))?;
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
        for (key, item) in obj {
            if let Some(schema) = s["properties"].get(key) {
                validate_at(schema, item, &format!("{path}.{key}"))?;
            } else if s["additionalProperties"] == false {
                return Err(fail());
            }
        }
    }
    Ok(())
}

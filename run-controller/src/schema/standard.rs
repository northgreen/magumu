//! 自包含 Draft 2020-12 工具声明；引用只解析当前文档，禁止网络检索。
use crate::{Error, Result};
use serde_json::Value;
use std::{cell::RefCell, collections::VecDeque, sync::Arc};

const DRAFT: &str = "https://json-schema.org/draft/2020-12/schema";
thread_local! {
    // 工具调用复用编译结果，缓存项和声明字节均有界。
    static CACHE: RefCell<VecDeque<(Value, Arc<jsonschema::Validator>)>> =
        const { RefCell::new(VecDeque::new()) };
}

pub(super) fn selected(schema: &Value) -> bool {
    schema.get("$schema").and_then(Value::as_str) == Some(DRAFT)
}

fn invalid() -> Error {
    Error::Configuration("工具Schema必须是有界自包含的2020-12声明".into())
}

pub(super) fn compile(schema: &Value) -> Result<Arc<jsonschema::Validator>> {
    if let Some(found) = CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|(key, _)| key == schema)
            .map(|(_, compiled)| compiled.clone())
    }) {
        return Ok(found);
    }
    if serde_json::to_vec(schema).map_err(|_| invalid())?.len() > 128 * 1024 {
        return Err(invalid());
    }
    inspect(schema, schema, 0, &mut 0)?;
    let validator = jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(schema)
        .map_err(|_| invalid())?;
    let validator = Arc::new(validator);
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= 16 {
            cache.pop_front();
        }
        cache.push_back((schema.clone(), validator.clone()));
    });
    Ok(validator)
}

pub(super) fn validate(schema: &Value, value: &Value) -> Result<()> {
    let validator = compile(schema)?;
    if validator.is_valid(value) {
        return Ok(());
    }
    // 原始值、正则及远端Schema文本均不进入错误详情。
    Err(Error::InvalidArguments("参数违反工具Schema".into()))
}

fn inspect(
    root: &Value,
    schema: &Value,
    depth: usize,
    nodes: &mut usize,
) -> Result<()> {
    *nodes += 1;
    if depth > 64 || *nodes > 4096 {
        return Err(invalid());
    }
    if schema.is_boolean() {
        return Ok(());
    }
    let object = schema.as_object().ok_or_else(invalid)?;
    for (key, value) in object {
        match key.as_str() {
            "$schema" if value.as_str() == Some(DRAFT) => {}
            "$ref" => {
                let reference = value.as_str().ok_or_else(invalid)?;
                let pointer =
                    reference.strip_prefix('#').ok_or_else(invalid)?;
                if !pointer.starts_with('/') || root.pointer(pointer).is_none()
                {
                    return Err(invalid());
                }
            }
            "$defs" | "properties" | "patternProperties"
            | "dependentSchemas" => {
                for child in value.as_object().ok_or_else(invalid)?.values() {
                    inspect(root, child, depth + 1, nodes)?;
                }
            }
            "items"
            | "contains"
            | "additionalProperties"
            | "unevaluatedProperties"
            | "unevaluatedItems"
            | "propertyNames"
            | "not"
            | "if"
            | "then"
            | "else" => {
                inspect(root, value, depth + 1, nodes)?;
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                for child in value.as_array().ok_or_else(invalid)? {
                    inspect(root, child, depth + 1, nodes)?;
                }
            }
            "format" => {
                if !matches!(
                    value.as_str(),
                    Some(
                        "date-time"
                            | "date"
                            | "time"
                            | "duration"
                            | "email"
                            | "hostname"
                            | "ipv4"
                            | "ipv6"
                            | "uri"
                            | "uri-reference"
                            | "uuid"
                            | "regex"
                            | "json-pointer"
                            | "relative-json-pointer"
                    )
                ) {
                    return Err(invalid());
                }
            }
            "type" | "title" | "description" | "default" | "examples"
            | "enum" | "const" | "required" | "dependentRequired"
            | "minimum" | "maximum" | "exclusiveMinimum"
            | "exclusiveMaximum" | "multipleOf" | "minLength" | "maxLength"
            | "pattern" | "minItems" | "maxItems" | "uniqueItems"
            | "minContains" | "maxContains" | "minProperties"
            | "maxProperties" | "readOnly" | "writeOnly" | "deprecated" => {}
            _ => return Err(invalid()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defs_oneof_and_closed_objects_are_enforced() {
        let schema = json!({
            "$schema": DRAFT,
            "$defs": {"positive": {"type": "integer", "minimum": 1}},
            "type": "object",
            "properties": {"value": {"oneOf": [
                {"$ref": "#/$defs/positive"},
                {"type": "string", "pattern": "^ok$"}
            ]}},
            "required": ["value"],
            "additionalProperties": false
        });
        compile(&schema).unwrap();
        validate(&schema, &json!({"value": 2})).unwrap();
        validate(&schema, &json!({"value": "ok"})).unwrap();
        for value in [
            json!({"value": 0}),
            json!({"value": "bad"}),
            json!({}),
            json!({"value": 2, "extra": true}),
        ] {
            assert!(validate(&schema, &value).is_err());
        }
    }

    #[test]
    fn remote_refs_unknown_constraints_and_dialects_are_rejected() {
        for extra in [
            json!({"$ref": "https://example.invalid/schema"}),
            json!({"madeUpConstraint": true}),
            json!({"$dynamicRef": "#root"}),
            json!({"format": "unknown-must-not-be-ignored"}),
        ] {
            let mut schema = json!({"$schema": DRAFT});
            schema
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(compile(&schema).is_err());
        }
    }
}

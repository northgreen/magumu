//! 所选离线目录的引用候选；描述仍来自Agent所有者Schema。
use magumu_run_controller::{
    Error, Result,
    model_catalog::{CatalogReference, ModelCatalog},
};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn annotate(schema: &mut Value, document: &Value) -> Result<()> {
    let mut references = Vec::new();
    let catalogs: Vec<CatalogReference> = serde_json::from_value(
        document
            .get("catalogs")
            .cloned()
            .unwrap_or(serde_json::json!([])),
    )?;
    let mut unique = BTreeSet::new();
    for source in catalogs {
        for entry in ModelCatalog::load(&source.path)?.entries {
            let reference = format!("{}/{}", entry.provider, entry.model);
            if !unique.insert(reference.clone()) {
                return Err(Error::Configuration(format!(
                    "catalogs 来源身份冲突：{reference}",
                )));
            }
            references.push(reference);
        }
    }
    if !references.is_empty() {
        decorate(schema, "metadata_from", "enum", &references);
    }
    let mut local = Vec::new();
    for provider in document
        .get("providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = provider["name"].as_str() else {
            continue;
        };
        for model in provider["models"].as_array().into_iter().flatten() {
            if let Some(model) = model
                .get("name")
                .or_else(|| model.get("model"))
                .and_then(Value::as_str)
            {
                local.push(format!("{name}/{model}"));
            }
        }
    }
    // examples提供补全但不禁止语法有效的缺失默认；运行时仍按统一规则回退。
    if !local.is_empty() {
        decorate(schema, "default_model", "examples", &local);
    }
    Ok(())
}
fn decorate(schema: &mut Value, field: &str, keyword: &str, values: &[String]) {
    match schema {
        Value::Object(object) => {
            if let Some(properties) =
                object.get_mut("properties").and_then(Value::as_object_mut)
                && let Some(property) = properties.get_mut(field)
            {
                property[keyword] = serde_json::json!(values);
                if keyword == "enum" {
                    // 限定候选后，所有者的通用示例须同步为当前目录合法值。
                    property["examples"] = serde_json::json!(
                        values.iter().take(3).collect::<Vec<_>>()
                    );
                }
            }
            for value in object.values_mut() {
                decorate(value, field, keyword, values);
            }
        }
        Value::Array(array) => {
            for value in array {
                decorate(value, field, keyword, values);
            }
        }
        _ => {}
    }
}

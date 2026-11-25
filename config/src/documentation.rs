//! 文档直接取自Schema；只遍历Schema位置，不把examples中的业务对象当作声明。
use crate::{DRAFT, Error, ErrorKind, Result};
use serde_json::{Value, json};

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 65_536;

/// 回调的required表示根或用户字段位置，需要直接或经本地引用提供说明。
fn walk(
    id: &str,
    node: &Value,
    path: &str,
    depth: usize,
    remaining: &mut usize,
    required: bool,
    visit: &mut impl FnMut(&Value, &str, bool) -> Result<()>,
) -> Result<()> {
    if depth > MAX_DEPTH || *remaining == 0 {
        return Err(Error::at(
            ErrorKind::InvalidSchema,
            id,
            path,
            "schema-budget",
        ));
    }
    *remaining -= 1;
    visit(node, path, required)?;
    for keyword in ["properties", "patternProperties", "definitions"] {
        if let Some(map) = node.get(keyword).and_then(Value::as_object) {
            for (key, child) in map {
                let next = format!("{path}/{keyword}/{}", escape(key));
                walk(
                    id,
                    child,
                    &next,
                    depth + 1,
                    remaining,
                    keyword != "definitions",
                    visit,
                )?;
            }
        }
    }
    for keyword in ["allOf", "anyOf", "oneOf"] {
        if let Some(children) = node.get(keyword).and_then(Value::as_array) {
            for (index, child) in children.iter().enumerate() {
                walk(
                    id,
                    child,
                    &format!("{path}/{keyword}/{index}"),
                    depth + 1,
                    remaining,
                    false,
                    visit,
                )?;
            }
        }
    }
    for keyword in [
        "items",
        "additionalItems",
        "additionalProperties",
        "not",
        "if",
        "then",
        "else",
    ] {
        if let Some(child) = node.get(keyword).filter(|child| child.is_object()) {
            walk(
                id,
                child,
                &format!("{path}/{keyword}"),
                depth + 1,
                remaining,
                false,
                visit,
            )?;
        }
    }
    if let Some(children) = node.get("items").and_then(Value::as_array) {
        for (index, child) in children.iter().enumerate() {
            walk(
                id,
                child,
                &format!("{path}/items/{index}"),
                depth + 1,
                remaining,
                false,
                visit,
            )?;
        }
    }
    if let Some(dependencies) = node.get("dependencies").and_then(Value::as_object) {
        for (key, child) in dependencies.iter().filter(|(_, value)| value.is_object()) {
            walk(
                id,
                child,
                &format!("{path}/dependencies/{}", escape(key)),
                depth + 1,
                remaining,
                false,
                visit,
            )?;
        }
    }
    Ok(())
}
fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}
fn described(root: &Value, node: &Value, seen: &mut Vec<String>) -> bool {
    if node
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|description| !description.trim().is_empty())
    {
        return true;
    }
    let Some(reference) = node.get("$ref").and_then(Value::as_str) else {
        return false;
    };
    let Some(pointer) = reference.strip_prefix('#') else {
        return false;
    };
    if seen.len() >= MAX_DEPTH || seen.iter().any(|old| old == pointer) {
        return false;
    }
    seen.push(pointer.into());
    root.pointer(pointer)
        .is_some_and(|target| described(root, target, seen))
}
pub(crate) fn check_structure(id: &str, root: &Value) -> Result<()> {
    let mut remaining = MAX_NODES;
    walk(
        id,
        root,
        "",
        0,
        &mut remaining,
        true,
        &mut |node, path, required| {
            if let Some(draft) = node.get("$schema")
                && draft.as_str() != Some(DRAFT)
            {
                return Err(Error::at(
                    ErrorKind::InvalidSchema,
                    id,
                    path,
                    "schema-dialect",
                ));
            }
            if let Some(reference) = node.get("$ref") {
                let local = reference.as_str().filter(|value| value.starts_with('#'));
                if local.is_none_or(|reference| root.pointer(&reference[1..]).is_none()) {
                    return Err(Error::at(
                        ErrorKind::InvalidSchema,
                        id,
                        path,
                        "local-reference",
                    ));
                }
            }
            if !path.is_empty() && node.get("$id").is_some() {
                return Err(Error::at(
                    ErrorKind::InvalidSchema,
                    id,
                    path,
                    "nested-resource-id",
                ));
            }
            if required && !described(root, node, &mut vec![]) {
                return Err(Error::at(
                    ErrorKind::MissingDescription,
                    id,
                    path,
                    "description",
                ));
            }
            Ok(())
        },
    )
}

/// 将原根完整嵌入探针并重定位本地引用，保留递归引用与被测节点的上下文。
fn example_schema(root: &Value, pointer: &str) -> Value {
    let mut embedded = root.clone();
    rebase_references(&mut embedded);
    if let Some(object) = embedded.as_object_mut() {
        object.remove("$id");
    }
    json!({
        "$schema": DRAFT,
        "definitions": { "configuration": embedded },
        "$ref": format!("#/definitions/configuration{pointer}")
    })
}
fn rebase_references(node: &mut Value) {
    // 此变换仅服务于已验证的Schema节点，不改变默认值/示例内部的同名业务键。
    if let Some(reference) = node.get_mut("$ref")
        && let Some(pointer) = reference.as_str().and_then(|value| value.strip_prefix('#'))
    {
        *reference = Value::String(format!("#/definitions/configuration{pointer}"));
    }
    for keyword in [
        "properties",
        "patternProperties",
        "definitions",
        "dependencies",
    ] {
        if let Some(map) = node.get_mut(keyword).and_then(Value::as_object_mut) {
            for child in map.values_mut().filter(|child| child.is_object()) {
                rebase_references(child);
            }
        }
    }
    for keyword in ["allOf", "anyOf", "oneOf", "items"] {
        if let Some(children) = node.get_mut(keyword).and_then(Value::as_array_mut) {
            for child in children {
                rebase_references(child);
            }
        }
    }
    for keyword in [
        "items",
        "additionalItems",
        "additionalProperties",
        "not",
        "if",
        "then",
        "else",
    ] {
        if let Some(child) = node.get_mut(keyword).filter(|child| child.is_object()) {
            rebase_references(child);
        }
    }
}
pub(crate) fn check_examples(id: &str, root: &Value) -> Result<()> {
    let mut remaining = MAX_NODES;
    walk(
        id,
        root,
        "",
        0,
        &mut remaining,
        false,
        &mut |node, path, _| {
            let defaults = node.get("default").into_iter();
            let examples = node
                .get("examples")
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            let values = defaults.chain(examples).collect::<Vec<_>>();
            if values.is_empty() {
                return Ok(());
            }
            let validator = jsonschema::draft7::options()
                .should_validate_formats(true)
                .build(&example_schema(root, path))
                .map_err(|_| Error::at(ErrorKind::InvalidSchema, id, path, "example-schema"))?;
            if values.iter().any(|value| !validator.is_valid(value)) {
                return Err(Error::at(
                    ErrorKind::InvalidExample,
                    id,
                    path,
                    "default-or-example",
                ));
            }
            Ok(())
        },
    )
}

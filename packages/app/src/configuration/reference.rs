//! 中文参考只遍历已注册Schema，不维护第二份字段说明或读取有效配置。
use serde_json::Value;
use std::{collections::BTreeSet, fmt::Write};

pub(super) fn render(schema: &Value) -> String {
    let mut output = String::from("# 配置参考\n\n");
    output.push_str("此文档由组件注册的 Schema 生成；默认值是声明，不代表编辑器自动填值。\n\n");
    visit(
        schema,
        schema,
        "",
        true,
        0,
        &mut BTreeSet::new(),
        &mut output,
    );
    output
}
fn visit(
    root: &Value,
    node: &Value,
    path: &str,
    required: bool,
    depth: usize,
    references: &mut BTreeSet<String>,
    output: &mut String,
) {
    if depth > 32 {
        return;
    }
    let reference = node.get("$ref").and_then(Value::as_str);
    let target = reference
        .and_then(|value| value.strip_prefix('#'))
        .and_then(|pointer| root.pointer(pointer))
        .unwrap_or(node);
    let description = node
        .get("description")
        .or_else(|| target.get("description"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let title = if path.is_empty() { "/" } else { path };
    let _ = writeln!(output, "## `{}`\n", safe(title));
    if !description.is_empty() {
        let _ = writeln!(output, "{}\n", safe(description));
    }
    let kind = target
        .get("type")
        .map(Value::to_string)
        .unwrap_or_else(|| "联合或引用类型".into());
    let _ = writeln!(
        output,
        "- 类型：{}\n- 必填：{}",
        safe(&kind),
        if required { "是" } else { "否" }
    );
    for (keyword, label) in [
        ("minimum", "最小值"),
        ("maximum", "最大值"),
        ("exclusiveMinimum", "严格大于"),
        ("exclusiveMaximum", "严格小于"),
        ("multipleOf", "步进倍数"),
        ("minLength", "最短长度"),
        ("maxLength", "最长长度"),
        ("minItems", "最少项数"),
        ("maxItems", "最多项数"),
        ("uniqueItems", "各项唯一"),
        ("minProperties", "最少属性数"),
        ("maxProperties", "最多属性数"),
        ("pattern", "字符模式"),
        ("format", "格式"),
        ("enum", "可选值"),
        ("const", "固定值"),
    ] {
        if let Some(value) = node.get(keyword).or_else(|| target.get(keyword)) {
            let _ =
                writeln!(output, "- {label}：`{}`", safe(&value.to_string()));
        }
    }
    let sensitive = node.get("writeOnly").or_else(|| target.get("writeOnly"))
        == Some(&Value::Bool(true));
    for (keyword, label) in [("default", "默认值"), ("examples", "示例")] {
        if !sensitive
            && let Some(value) =
                node.get(keyword).or_else(|| target.get(keyword))
        {
            let _ =
                writeln!(output, "- {label}：`{}`", safe(&value.to_string()));
        }
    }
    output.push('\n');
    if let Some(reference) = reference
        && !references.insert(reference.into())
    {
        output.push_str("递归引用不重复展开；完整约束见 Schema。\n\n");
        return;
    }
    if let Some(properties) =
        target.get("properties").and_then(Value::as_object)
    {
        for (name, child) in properties {
            let child_required = target
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|names| {
                    names.iter().any(|value| value.as_str() == Some(name))
                });
            visit(
                root,
                child,
                &format!(
                    "{path}/{}",
                    name.replace('~', "~0").replace('/', "~1")
                ),
                child_required,
                depth + 1,
                references,
                output,
            );
        }
    }
    if let Some(items) = target.get("items").filter(|value| value.is_object()) {
        visit(
            root,
            items,
            &format!("{path}/*"),
            false,
            depth + 1,
            references,
            output,
        );
    }
    for keyword in ["allOf", "anyOf", "oneOf"] {
        if let Some(branches) = target.get(keyword).and_then(Value::as_array) {
            for (index, branch) in branches.iter().enumerate() {
                let _ = writeln!(output, "### {keyword} 分支 {}\n", index + 1);
                visit(root, branch, path, false, depth + 1, references, output);
            }
        }
    }
    for (keyword, label) in [
        ("if", "条件"),
        ("then", "条件成立"),
        ("else", "条件不成立"),
        ("not", "禁止匹配"),
        ("contains", "至少匹配一项"),
        ("propertyNames", "属性名称"),
        ("additionalProperties", "动态键"),
    ] {
        if let Some(child) =
            target.get(keyword).filter(|value| value.is_object())
        {
            let _ = writeln!(output, "### {label}\n");
            let child_path = match keyword {
                "additionalProperties" | "contains" => format!("{path}/*"),
                _ => path.to_owned(),
            };
            visit(
                root,
                child,
                &child_path,
                false,
                depth + 1,
                references,
                output,
            );
        }
    }
    if let Some(reference) = reference {
        references.remove(reference);
    }
}
fn safe(text: &str) -> String {
    let mut output = String::new();
    for character in text.chars() {
        if character.is_control() && !matches!(character, '\n' | '\t') {
            output.extend(character.escape_default());
        } else {
            output.push(character);
        }
    }
    output
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn descriptions_and_constraints_come_from_the_same_schema() {
        let schema = json!({
            "description": "配置说明",
            "type": "object",
            "required": ["count"],
            "properties": {
                "count": {
                    "description": "计数单位为项",
                    "type": "integer",
                    "minimum": 1
                }
            }
        });
        let document = render(&schema);
        assert!(document.contains("计数单位为项"));
        assert!(document.contains("最小值：`1`"));
        assert!(document.contains("必填：是"));
        assert!(document.contains("/count"));
    }
    #[test]
    fn conditional_constraints_do_not_invent_configuration_path_segments() {
        let schema = json!({
            "description":"配置", "type":"object", "properties":{
                "value":{"description":"取值", "allOf":[{
                    "type":"string", "pattern":"^[a-z]+$"
                }]}
            }
        });
        let document = render(&schema);
        assert!(document.contains("## `/value`"));
        assert!(document.contains("字符模式"));
        assert!(!document.contains("/value/分支"));
    }
    #[test]
    fn terminal_controls_are_escaped_and_recursive_references_terminate() {
        let schema = json!({
            "description": "说明\u{1b}[31m",
            "type": "object",
            "properties": {
                "again": {
                    "description": "递归",
                    "$ref": "#"
                }
            }
        });
        let document = render(&schema);
        assert!(!document.contains('\u{1b}'));
        assert!(document.contains("递归引用不重复展开"));
        assert!(document.len() < 4096);
    }
}

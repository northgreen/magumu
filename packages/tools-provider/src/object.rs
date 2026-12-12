//! Object 工具的模型边缘；动作继续使用原工具键和参数进行授权。
//!
//! 输入必须是当前主体已经裁剪的工具快照。投影只合并可见动作，解码结果
//! 仍需交给运行侧复核角色、父执行上限、代次和字段策略。
use crate::ToolSpec;
use serde_json::{Value, json};

/// 已解码的原动作；调用身份由运行侧保留。
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    /// 原动作权限键。
    pub tool: String,
    /// 原字段规则及执行器消费的参数。
    pub arguments: Value,
}

/// 将已经授权的发信动作合并为带类型化目标的 `send`。
///
/// 仅获授 `agent.send` 时只生成 Agent 分支；群 Route/Acknowledge 继续
/// 由 `group.send` 承载。该函数不修改输入快照。
pub fn project(specs: &[ToolSpec]) -> Vec<ToolSpec> {
    let mut result = Vec::new();
    let mut branches = Vec::new();
    let mut send = None;
    for spec in specs {
        let kind = match spec.name.as_str() {
            "agent.ask" => Some("User"),
            "agent.send" => Some("Agent"),
            "group.send" => Some("Group"),
            _ => None,
        };
        let Some(kind) = kind else {
            result.push(spec.clone());
            continue;
        };
        let mut input = spec.input.clone();
        if kind == "Group" {
            let Some(variants) = input["oneOf"].as_array() else {
                result.push(spec.clone());
                continue;
            };
            let Some(post) = variants.iter().find(|variant| {
                variant["properties"]["kind"]["const"] == "Post"
            }) else {
                result.push(spec.clone());
                continue;
            };
            let body = post["properties"]["value"].clone();
            let mut controls = spec.clone();
            controls.input["oneOf"] = Value::Array(
                variants
                    .iter()
                    .filter(|variant| *variant != post)
                    .cloned()
                    .collect(),
            );
            controls.description =
                "群路由与确认控制；发送群消息使用 send 的 Group 目标".into();
            result.push(controls);
            input = body;
        }
        if kind == "User" {
            let question = input["properties"]
                .as_object_mut()
                .and_then(|properties| properties.remove("question"));
            let Some(question) = question else {
                result.push(spec.clone());
                continue;
            };
            input["properties"]["text"] = question;
            input["required"] = json!(["text"]);
        }
        let mut target = json!({
            "type": "object",
            "properties": {
                "kind": {
                    "const": kind,
                    "type": "string"
                }
            },
            "required": ["kind"],
            "additionalProperties": false
        });
        let id_field = match kind {
            "Agent" => Some("to"),
            "Group" => Some("group"),
            _ => None,
        };
        if let Some(field) = id_field {
            let id = input["properties"]
                .as_object_mut()
                .and_then(|properties| properties.remove(field))
                .expect("内置发信动作必须声明目标身份");
            target["properties"]["id"] = id;
            target["required"] = json!(["kind", "id"]);
            input["required"]
                .as_array_mut()
                .expect("内置发信动作必须声明必填字段")
                .retain(|value| value != field);
        }
        input["properties"]["target"] = target;
        input["required"]
            .as_array_mut()
            .expect("内置发信动作必须声明必填字段")
            .push(json!("target"));
        branches.push(input);
        send.get_or_insert_with(|| spec.clone());
    }
    if let Some(mut spec) = send {
        spec.name = "send".into();
        spec.description = concat!(
            "发送消息。target.kind 为 User 时等待用户回答；",
            "Agent 为数据邮件；Group 保留附件、提及和回复。",
            "目标动作按当前角色与执行上限裁剪，取消沿原等待链处理。"
        )
        .into();
        // 方言声明使宿主使用完整 Schema 校验 oneOf 与嵌套目标约束。
        spec.input = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "oneOf": branches
        });
        // 群动作及等待用户的调用保留串行准入。
        spec.parallel = false;
        result.push(spec);
    }
    result
}

/// 用冻结的模型 Schema 校验后还原动作；不产生授权或副作用。
pub fn decode(
    specs: &[ToolSpec],
    name: &str,
    arguments: &Value,
) -> std::result::Result<Action, String> {
    if name != "send" {
        return Ok(Action {
            tool: name.into(),
            arguments: arguments.clone(),
        });
    }
    let (tool, field) = match arguments["target"]["kind"].as_str() {
        Some("User") => ("agent.ask", None),
        Some("Agent") => ("agent.send", Some("to")),
        Some("Group") => ("group.send", Some("group")),
        _ => return Err("send 需要 User/Agent/Group 类型化目标".into()),
    };
    if !specs.iter().any(|spec| spec.name == tool) {
        return Err("send 目标动作未进入冻结工具快照".into());
    }
    let mut arguments = arguments.clone();
    let target = arguments
        .as_object_mut()
        .ok_or("send 参数必须为对象")?
        .remove("target")
        .ok_or("send 缺少 target")?;
    if let Some(field) = field {
        arguments[field] = target["id"].clone();
    }
    if tool == "agent.ask" {
        let text = arguments
            .as_object_mut()
            .unwrap()
            .remove("text")
            .ok_or("send 缺少 text")?;
        arguments["question"] = text;
    }
    if tool == "group.send" {
        arguments = json!({
            "kind": "Post",
            "value": arguments
        });
    }
    Ok(Action {
        tool: tool.into(),
        arguments,
    })
}

#[cfg(test)]
mod tests;

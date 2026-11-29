//! SSE完整协议重组；缓冲上限由Meter强制为64KiB，半帧和截断拒绝。
use super::{Failure, Purpose};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn assemble(
    purpose: Purpose,
    frames: &[Vec<u8>],
) -> Result<(Value, Vec<String>), Failure> {
    if frames.len() > 1024 {
        return Err(Failure::Capacity);
    }
    let mut values = Vec::new();
    let mut bytes = 0;
    let mut secrets = Vec::new();
    for frame in frames {
        bytes += frame.len();
        if bytes > 65536 {
            return Err(Failure::Capacity);
        }
        let value: Value = serde_json::from_slice(frame).map_err(|_| Failure::InvalidMetadata)?;
        super::redaction::discover(&value, &mut secrets);
        values.push(value);
    }
    let value = match purpose {
        Purpose::Chat => chat(values)?,
        Purpose::Responses => responses(values)?,
        _ => return Err(Failure::InvalidMetadata),
    };
    Ok((value, secrets))
}
fn chat(values: Vec<Value>) -> Result<Value, Failure> {
    let mut text = String::new();
    let mut calls = BTreeMap::<u64, (String, String, String)>::new();
    let mut usage = Value::Null;
    let mut finish = Value::Null;
    for value in values {
        if let Some(current) = value.get("usage") {
            usage = current.clone();
        }
        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            if value.get("usage").is_some() {
                continue;
            }
            return Err(Failure::InvalidMetadata);
        };
        if choices.len() > 1 {
            return Err(Failure::InvalidMetadata);
        }
        let Some(choice) = choices.first() else {
            continue;
        };
        let delta = &choice["delta"];
        if let Some(part) = delta["content"].as_str() {
            text.push_str(part);
        }
        if !choice["finish_reason"].is_null() {
            finish = choice["finish_reason"].clone();
        }
        if let Some(parts) = delta["tool_calls"].as_array() {
            for part in parts {
                let index = part["index"].as_u64().ok_or(Failure::InvalidMetadata)?;
                let entry = calls.entry(index).or_default();
                append(&mut entry.0, &part["id"]);
                append(&mut entry.1, &part["function"]["name"]);
                append(&mut entry.2, &part["function"]["arguments"]);
            }
        }
    }
    let mut tools = Vec::new();
    for (_, (id, name, arguments)) in calls {
        if id.is_empty() || name.is_empty() {
            return Err(Failure::InvalidMetadata);
        }
        let arguments: Value =
            serde_json::from_str(&arguments).map_err(|_| Failure::InvalidMetadata)?;
        tools.push(json!({"id": id, "type": "function",
            "function": {"name": name, "arguments": arguments}}));
    }
    Ok(
        json!({"choices": [{"message": {"role": "assistant", "content": text,
        "tool_calls": tools}, "finish_reason": finish}], "usage": usage}),
    )
}
fn responses(values: Vec<Value>) -> Result<Value, Failure> {
    let mut text = String::new();
    let mut arguments = BTreeMap::<u64, String>::new();
    let mut items = BTreeMap::<u64, Value>::new();
    let mut completed = None;
    for value in values {
        match value["type"].as_str().ok_or(Failure::InvalidMetadata)? {
            "response.output_text.delta" => append(&mut text, &value["delta"]),
            "response.output_item.added" | "response.output_item.done" => {
                let index = value["output_index"]
                    .as_u64()
                    .ok_or(Failure::InvalidMetadata)?;
                items.insert(index, value["item"].clone());
            }
            "response.function_call_arguments.delta" => {
                let index = value["output_index"]
                    .as_u64()
                    .ok_or(Failure::InvalidMetadata)?;
                append(arguments.entry(index).or_default(), &value["delta"]);
            }
            "response.completed" => completed = value.get("response").cloned(),
            "response.created"
            | "response.in_progress"
            | "response.output_text.done"
            | "response.refusal.done"
            | "response.content_part.added"
            | "response.content_part.done"
            | "response.function_call_arguments.done" => {}
            kind if kind.starts_with("response.reasoning") => {}
            _ => return Err(Failure::InvalidMetadata),
        }
    }
    if let Some(response) = completed.filter(|r| r["output"].is_array()) {
        return Ok(json!({"response": response}));
    }
    for (index, args) in arguments {
        let parsed: Value = serde_json::from_str(&args).map_err(|_| Failure::InvalidMetadata)?;
        items
            .entry(index)
            .or_insert_with(|| json!({"type": "function_call"}))["arguments"] = parsed;
    }
    let mut output: Vec<_> = items.into_values().collect();
    output.push(json!({"type": "message", "role": "assistant",
        "content": [{"type": "output_text", "text": text}]}));
    Ok(json!({"output": output}))
}
fn append(target: &mut String, value: &Value) {
    if let Some(value) = value.as_str() {
        target.push_str(value);
    }
}

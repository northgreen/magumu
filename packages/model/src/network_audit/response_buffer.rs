//! 故障缓冲保留事件结构；分片增量在正文脱敏前统一排除。
use super::Purpose;
use serde_json::{Value, json};

/// 帧预算为封装、分隔符及占位标记预留空间。
pub(super) const MAX_BYTES: usize = 62 * 1024;

/// 帧与封装共用64KiB预算；转换后的膨胀同样标记截断。
pub(super) fn snapshot(
    items: Vec<Vec<u8>>,
    completed: bool,
    mut truncated: bool,
    purpose: Purpose,
) -> Value {
    let mut frames = Vec::new();
    let mut bytes = 0;
    for item in items {
        let Some(value) = frame(&item) else {
            truncated = true;
            break;
        };
        bytes += value.to_string().len() + 1;
        if bytes > MAX_BYTES {
            truncated = true;
            break;
        }
        frames.push(value);
    }
    let buffer = json!({
        "buffer": frames,
        "completed": completed,
        "truncated": truncated,
    });
    match purpose {
        Purpose::Chat => json!({"choices": [{"response_buffer": buffer}]}),
        _ => json!({"response": buffer}),
    }
}

/// 独立增量可能把凭据字段或值拆开，完整参数先解析再交给正文脱敏。
fn frame(bytes: &[u8]) -> Option<Value> {
    let mut value = serde_json::from_slice(bytes).ok()?;
    fragments(&mut value);
    Some(value)
}

fn fragments(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "delta" {
                    *value = json!("[EXCLUDED_FRAGMENT]");
                } else if key == "arguments" && value.is_string() {
                    *value = match serde_json::from_str(value.as_str().unwrap())
                    {
                        Ok(Value::String(text)) => json!({"value": text}),
                        Ok(parsed) => parsed,
                        Err(_) => json!({"incomplete": true}),
                    };
                    fragments(value);
                } else {
                    fragments(value);
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                fragments(value);
            }
        }
        Value::String(text) => {
            if let Ok(mut nested @ (Value::Object(_) | Value::Array(_))) =
                serde_json::from_str::<Value>(text)
            {
                fragments(&mut nested);
                *text = nested.to_string();
            }
        }
        _ => {}
    }
}

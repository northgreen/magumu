//! 正文模式的结构化脱敏；仅完整已知协议进入此路径。
use super::{Failure, Purpose};
use serde_json::Value;
use std::sync::OnceLock;

pub(super) fn body(
    value: &Value,
    secrets: &[String],
) -> Result<Value, Failure> {
    let mut secrets = secrets.to_vec();
    discover(value, &mut secrets)?;
    let mut nodes = 0;
    redact(value, &secrets, 0, &mut nodes)
}
pub(super) fn discover(
    value: &Value,
    secrets: &mut Vec<String>,
) -> Result<(), Failure> {
    let mut nodes = 0;
    let mut decoded_bytes = 0;
    discover_at(value, secrets, 0, &mut nodes, &mut decoded_bytes)
}

// 发现和脱敏分两遍：字段顺序不能决定后面的明文回显是否泄漏。
// 嵌套JSON与外层共用预算，超过限额时拒绝整次采集，不保留半份正文。
fn discover_at(
    value: &Value,
    secrets: &mut Vec<String>,
    depth: u32,
    nodes: &mut u32,
    bytes: &mut usize,
) -> Result<(), Failure> {
    *nodes += 1;
    if depth > 32 || *nodes > 4096 {
        return Err(Failure::Capacity);
    }
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if sensitive(key) {
                    remember_secret(value, secrets)?;
                }
                discover_at(value, secrets, depth + 1, nodes, bytes)?;
            }
        }
        Value::Array(values) => {
            for value in values {
                discover_at(value, secrets, depth + 1, nodes, bytes)?;
            }
        }
        Value::String(text) => {
            discover_text(text, secrets, depth, nodes, bytes)?;
        }
        _ => {}
    }
    Ok(())
}

fn remember_secret(
    value: &Value,
    secrets: &mut Vec<String>,
) -> Result<(), Failure> {
    let Some(value) = value.as_str().filter(|text| !text.is_empty()) else {
        return Ok(());
    };
    if value.len() > 4096 || secrets.len() >= 1024 {
        return Err(Failure::Capacity);
    }
    if !secrets.iter().any(|secret| secret == value) {
        secrets.push(value.to_owned());
    }
    Ok(())
}

fn discover_text(
    text: &str,
    secrets: &mut Vec<String>,
    depth: u32,
    nodes: &mut u32,
    bytes: &mut usize,
) -> Result<(), Failure> {
    *bytes = bytes.saturating_add(text.len());
    if *bytes > 262144 {
        return Err(Failure::Capacity);
    }
    if matches!(text.trim_start().as_bytes().first(), Some(b'{' | b'['))
        && let Ok(nested) = super::content::parse(text.as_bytes())
    {
        discover_at(&nested, secrets, depth + 1, nodes, bytes)?;
    }
    Ok(())
}
fn redact(
    value: &Value,
    secrets: &[String],
    depth: u32,
    nodes: &mut u32,
) -> Result<Value, Failure> {
    *nodes += 1;
    if depth > 32 || *nodes > 4096 {
        return Err(Failure::Capacity);
    }
    Ok(match value {
        Value::String(value) => {
            if let Ok(nested) = serde_json::from_str::<Value>(value)
                && matches!(nested, Value::Object(_) | Value::Array(_))
            {
                let protected = redact(&nested, secrets, depth + 1, nodes)?;
                serde_json::to_string(&protected)
                    .map_err(|_| Failure::InvalidMetadata)?
                    .into()
            } else {
                text(value, secrets).into()
            }
        }
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| redact(value, secrets, depth + 1, nodes))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(fields) => {
            if fields
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| {
                    kind.contains("image")
                        || kind.contains("audio")
                        || kind.contains("reasoning")
                        || kind.contains("opaque")
                })
            {
                return Ok("[EXCLUDED]".into());
            }
            let mut output = serde_json::Map::new();
            for (key, value) in fields {
                let protected = if sensitive(key) {
                    Value::String("[REDACTED]".into())
                } else if key == "arguments" && value.is_string() {
                    let parsed = super::content::parse(
                        value.as_str().unwrap().as_bytes(),
                    )?;
                    redact(&parsed, secrets, depth + 1, nodes)?
                } else {
                    redact(value, secrets, depth + 1, nodes)?
                };
                output.insert(text(key, secrets), protected);
            }
            Value::Object(output)
        }
        value => value.clone(),
    })
}
pub(super) fn recognized(purpose: Purpose, value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let has = |keys: &[&str]| keys.iter().any(|key| fields.contains_key(*key));
    match purpose {
        Purpose::Chat => has(&["messages", "choices", "usage", "error"]),
        Purpose::Responses => {
            has(&["input", "output", "response", "type", "error"])
        }
        Purpose::Discovery => has(&["data", "error"]),
        Purpose::Embedding => has(&["input", "data", "usage", "error"]),
        Purpose::Rerank => has(&["query", "documents", "results", "error"]),
        Purpose::OAuth => has(&[
            "access_token",
            "refresh_token",
            "id_token",
            "code",
            "client_id",
            "grant_type",
            "error",
            "token_type",
            "expires_in",
        ]),
        Purpose::Mcp => {
            fields.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        }
    }
}
fn sensitive(key: &str) -> bool {
    let key: String = key
        .chars()
        .filter(|ch| !matches!(ch, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect();
    matches!(
        key.as_str(),
        "authorization"
            | "proxyauthorization"
            | "cookie"
            | "setcookie"
            | "code"
            | "accesstoken"
            | "refreshtoken"
            | "idtoken"
            | "clientsecret"
            | "password"
            | "apikey"
            | "token"
            | "secret"
            | "signature"
            | "key"
            | "auth"
            | "imageurl"
            | "image"
            | "encryptedcontent"
            | "reasoning"
            | "reasoningcontent"
            | "opaque"
    ) || [
        "token",
        "secret",
        "password",
        "apikey",
        "authorization",
        "cookie",
    ]
    .iter()
    .any(|suffix| key.ends_with(suffix))
}
fn text(value: &str, secrets: &[String]) -> String {
    if value.contains("data:image/") || value.contains("data:audio/") {
        return "[EXCLUDED MEDIA]".into();
    }
    let mut output = crate::credentials::redact(value);
    // 长凭据优先，避免短前缀替换后残留同一凭据的后缀。
    let mut ordered: Vec<_> =
        secrets.iter().filter(|v| !v.is_empty()).collect();
    ordered.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for secret in &ordered {
        output = output.replace(secret.as_str(), "[REDACTED]");
    }
    static URL: OnceLock<regex::Regex> = OnceLock::new();
    let urls = URL
        .get_or_init(|| regex::Regex::new(r#"https?://[^\s<>\"']+"#).unwrap());
    output = urls
        .replace_all(&output, |capture: &regex::Captures<'_>| {
            clean_url(&capture[0], secrets)
        })
        .into_owned();
    static HEADER: OnceLock<regex::Regex> = OnceLock::new();
    let headers = HEADER.get_or_init(|| {
        regex::Regex::new(concat!(
            r"(?i)\b(?:authorization|proxy-authorization|",
            r"cookie|set-cookie)\s*:\s*[^\r\n]+",
        ))
        .unwrap()
    });
    output = headers
        .replace_all(&output, "[REDACTED HEADER]")
        .into_owned();
    static TOKEN: OnceLock<regex::Regex> = OnceLock::new();
    let tokens = TOKEN.get_or_init(|| {
        regex::Regex::new(concat!(
            r#"(?i)\b(?:bearer\s+|(?:access_token|refresh_token|"#,
            r#"id_token|code|api_key|client_secret)["']?\s*[:=]\s*"#,
            r#"["']?)[^&\s"'<>]+"#,
        ))
        .unwrap()
    });
    tokens.replace_all(&output, "[REDACTED TOKEN]").into_owned()
}
fn clean_url(value: &str, secrets: &[String]) -> String {
    let Ok(mut url) = reqwest::Url::parse(value) else {
        return "[REDACTED URL]".into();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let query: Vec<_> = url
        .query_pairs()
        .map(|(key, value)| {
            let protected = if sensitive(&key) {
                "[REDACTED]".into()
            } else {
                let mut value = value.into_owned();
                for secret in secrets.iter().filter(|v| !v.is_empty()) {
                    value = value.replace(secret, "[REDACTED]");
                }
                value
            };
            (key.into_owned(), protected)
        })
        .collect();
    url.set_query(None);
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    url.set_fragment(None);
    url.into()
}

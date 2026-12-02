//! 响应头只按固定名称读取，先限长再解析。
//! 关联标识先经凭据脱敏，再输出全长 SHA-256 摘要以便审计。
//! 摘要是单向关联表示，区别于可逆掩码；短值仍可能被枚举猜测。
use reqwest::header::HeaderMap;
use sha2::{Digest, Sha256};

pub(super) struct ResponseMetadata {
    pub request_id: Option<String>,
    pub retry_after_ms: Option<u64>,
    pub retry_after_unix_seconds: Option<u64>,
    pub remaining_requests: Option<u64>,
    pub limit_requests: Option<u64>,
    pub reset_requests_ms: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub limit_tokens: Option<u64>,
    pub reset_tokens_ms: Option<u64>,
}

impl ResponseMetadata {
    pub fn parse(headers: &HeaderMap) -> Self {
        let retry = header(headers, "retry-after");
        Self {
            request_id: header(headers, "x-request-id")
                .filter(|text| {
                    text.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)
                    })
                })
                .map(request_id_digest),
            retry_after_ms: retry
                .and_then(integer)
                .filter(|seconds| *seconds <= 86400)
                .and_then(|seconds| seconds.checked_mul(1000)),
            retry_after_unix_seconds: retry
                .and_then(|text| httpdate::parse_http_date(text).ok())
                .and_then(|date| {
                    date.duration_since(std::time::UNIX_EPOCH).ok()
                })
                .map(|duration| duration.as_secs()),
            remaining_requests: count(
                headers,
                "x-ratelimit-remaining-requests",
            ),
            limit_requests: count(headers, "x-ratelimit-limit-requests"),
            reset_requests_ms: reset(headers, "x-ratelimit-reset-requests"),
            remaining_tokens: count(headers, "x-ratelimit-remaining-tokens"),
            limit_tokens: count(headers, "x-ratelimit-limit-tokens"),
            reset_tokens_ms: reset(headers, "x-ratelimit-reset-tokens"),
        }
    }
}

fn request_id_digest(text: &str) -> String {
    let redacted = crate::credentials::redact(text);
    format!("sha256:{:x}", Sha256::digest(redacted.as_bytes()))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    if value.is_empty() || value.as_bytes().len() > 128 {
        return None;
    }
    value.to_str().ok()
}

fn integer(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn count(headers: &HeaderMap, name: &str) -> Option<u64> {
    header(headers, name).and_then(integer)
}

fn reset(headers: &HeaderMap, name: &str) -> Option<u64> {
    duration_ms(header(headers, name)?)
}

/// reset 为 0..24h、ms/s/m/h 降序组合；至多三位小数，向下取整至 ms。
fn duration_ms(mut text: &str) -> Option<u64> {
    let mut total = 0_u64;
    let mut previous_unit = u64::MAX;
    while !text.is_empty() {
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let number = &text[..end];
        let suffix = &text[end..];
        let (unit, rest) =
            [("ms", 1), ("s", 1000), ("m", 60000), ("h", 3600000)]
                .into_iter()
                .find_map(|(name, unit)| {
                    suffix.strip_prefix(name).map(|rest| (unit, rest))
                })?;
        if unit >= previous_unit {
            return None;
        }
        // 先累计微秒再检查范围，避免 24h0.001ms 被取整掩盖。
        total = total.checked_add(duration_part(number, unit * 1000)?)?;
        if total > 86_400_000_000 {
            return None;
        }
        previous_unit = unit;
        text = rest;
    }
    Some(total / 1000)
}

fn duration_part(number: &str, unit: u64) -> Option<u64> {
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let whole = integer(whole)?.checked_mul(unit)?;
    if fraction.is_empty() {
        return (!number.ends_with('.')).then_some(whole);
    }
    if fraction.len() > 3 {
        return None;
    }
    let fraction = integer(fraction)?.checked_mul(unit)?
        / 10_u64.pow(fraction.len() as u32);
    whole.checked_add(fraction)
}

#[cfg(test)]
#[path = "model_response_metadata_tests.rs"]
mod tests;

//! HTTP 响应边缘的有界规范化及重试投影，正文从不进入 Debug
use crate::{Error, ModelTimeoutPhase};

/// 首事件锁存后的结构化失败视图；消息只供策略匹配，Debug 仅显示固定分类。
pub struct RetryFailure<'a> {
    /// 稳定业务错误类别
    pub kind: &'static str,
    /// 真实 HTTP 状态
    pub http_status: Option<u16>,
    /// 严格 error.code 字符串
    pub code: Option<&'a str>,
    /// 传输失败阶段
    pub phase: Option<ModelTimeoutPhase>,
    /// 消费者发布边界，包含 usage、end 和被拒绝的 push
    pub published: bool,
    pub(crate) message: Option<&'a str>,
}
impl<'a> RetryFailure<'a> {
    /// 从业务错误构造投影；HTTP、传输和阶段超时进入策略。
    pub fn new(error: &'a Error, published: bool) -> Self {
        let mut value = Self {
            kind: error.kind(),
            http_status: None,
            code: None,
            phase: None,
            published,
            message: None,
        };
        match error {
            Error::ModelHttp {
                status,
                code,
                message,
                ..
            } => {
                value.http_status = Some(*status);
                value.code = code.as_deref().filter(|v| valid_code(v));
                // 外部 Adapter 的文本也只检查有界前缀；避免正则扫描无限数据。
                let end = message
                    .char_indices()
                    .nth(2048)
                    .map_or(message.len(), |(index, _)| index);
                value.message = Some(&message[..end]);
            }
            Error::ModelTransport { phase }
            | Error::ModelTimeout { phase, .. } => {
                value.phase = Some(*phase);
            }
            _ => {}
        }
        value
    }
    pub(crate) fn eligible(&self) -> bool {
        !self.published
            && (self.phase.is_some()
                || self.http_status.is_some_and(retry_http_status))
    }
}
impl std::fmt::Debug for RetryFailure<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetryFailure")
            .field("kind", &self.kind)
            .field("http_status", &self.http_status)
            .field("phase", &self.phase)
            .field("published", &self.published)
            .finish_non_exhaustive()
    }
}
pub(crate) fn valid_code(code: &str) -> bool {
    !code.is_empty() && code.len() <= 128 && code.bytes().all(code_byte)
}
fn code_byte(value: u8) -> bool {
    value.is_ascii_alphanumeric() || matches!(value, b'_' | b'-' | b'.' | b':')
}
pub(crate) fn retry_http_status(status: u16) -> bool {
    (400..=599).contains(&status) && !matches!(status, 401 | 403)
}

/// 只读取完整、受限 JSON 对象；非 JSON 或截断响应使用固定错误说明。
/// error.code 须为严格字符串；正文中的伪字段没有结构化身份。
pub(crate) fn http_detail(
    body: &[u8],
    key: Option<&str>,
) -> (Option<String>, String) {
    let parsed = (body.len() < 8192)
        .then(|| serde_json::from_slice::<HttpEnvelope>(body).ok())
        .flatten();
    let code = parsed
        .as_ref()
        .and_then(|v| v.error.as_ref()?.code.as_str())
        .filter(|v| valid_code(v))
        .filter(|v| key.is_none_or(|key| key.is_empty() || !v.contains(key)))
        .filter(|v| crate::credentials::redact(v) == *v)
        .map(str::to_owned);
    let detail = parsed.as_ref().and_then(|v| {
        v.error
            .as_ref()
            .and_then(|e| e.message.as_deref())
            .or(v.message.as_deref())
    });
    let detail = detail.unwrap_or("服务端未提供错误详情");
    let redacted = match key.filter(|key| !key.is_empty()) {
        Some(key) => detail.replace(key, "[REDACTED]"),
        None => detail.to_owned(),
    };
    let message = crate::credentials::redact(&redacted)
        .chars()
        .filter(|v| !v.is_control())
        .take(2048)
        .collect::<String>();
    (
        code,
        if message.trim().is_empty() {
            "服务端未提供错误详情".into()
        } else {
            message
        },
    )
}

// Serde 的具名字段检测重复键，防止 error.code 歧义被后值覆盖。
#[derive(serde::Deserialize)]
struct HttpEnvelope {
    error: Option<HttpError>,
    message: Option<String>,
}
#[derive(serde::Deserialize)]
struct HttpError {
    #[serde(default)]
    code: serde_json::Value,
    message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_bounded_structured_fields_cross_the_http_edge() {
        for code in ["42", "null", "{}", "[]", "true", "\"bad code\""] {
            let body = format!(r#"{{"error":{{"code":{code}}}}}"#);
            assert_eq!(http_detail(body.as_bytes(), None).0, None);
        }
        let body = br#"{"error":{"code":"busy","message":"key-SENTINEL"}}"#;
        let (code, message) = http_detail(body, Some("key-SENTINEL"));
        assert_eq!(code.as_deref(), Some("busy"));
        assert_eq!(message, "[REDACTED]");
        let duplicate = br#"{"error":{"code":"first","code":"busy"}}"#;
        assert_eq!(http_detail(duplicate, None).0, None);
        let oversized =
            format!(r#"{{"error":{{"code":"{}"}}}}"#, "x".repeat(129));
        assert_eq!(http_detail(oversized.as_bytes(), None).0, None);
        for body in [b"raw-SENTINEL".as_slice(), &vec![b'x'; 8192]] {
            assert_eq!(http_detail(body, None).1, "服务端未提供错误详情");
        }
    }
}

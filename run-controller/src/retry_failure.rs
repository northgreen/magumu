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

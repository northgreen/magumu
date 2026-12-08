//! 传输诊断只输出固定原因标签和计数，不记录URL、原始错误或模型正文
use std::{
    error::Error as _,
    time::{Duration, Instant},
};
#[path = "model_response_metadata.rs"]
mod response_metadata;

pub(crate) struct StreamLog {
    client_request_id: Option<String>,
    started: Instant,
    last_progress: Instant,
    last_bytes: u64,
    pub chunks: u64,
    pub bytes: u64,
    pub frames: u64,
    pub pending: usize,
    pub completed: bool,
    first_byte_ms: Option<u64>,
    last_chunk: Option<Instant>,
    status: Option<u16>,
    content_type: &'static str,
    encoding: &'static str,
    content_length: Option<u64>,
}
impl StreamLog {
    pub fn new() -> Self {
        Self {
            client_request_id: None,
            started: Instant::now(),
            last_progress: Instant::now(),
            last_bytes: 0,
            chunks: 0,
            bytes: 0,
            frames: 0,
            pending: 0,
            completed: false,
            first_byte_ms: None,
            last_chunk: None,
            status: None,
            content_type: "unknown",
            encoding: "unknown",
            content_length: None,
        }
    }
    pub fn request(&mut self, request_id: String) {
        self.client_request_id = Some(request_id);
        tracing::debug!(
            event = "model_request_headers",
            client_request_id = self.client_request_id.as_deref(),
            "已生成 HTTP 请求关联标识"
        );
    }
    pub fn headers(&mut self, response: &reqwest::Response) {
        self.status = Some(response.status().as_u16());
        let content_type = match response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
        {
            Some("text/event-stream") => "event_stream",
            Some("application/json") => "json",
            None => "absent",
            _ => "other",
        };
        let encoding = match response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok())
        {
            None => "absent",
            Some("identity") => "identity",
            Some("gzip") => "gzip",
            Some("br") => "br",
            Some("deflate") => "deflate",
            Some("zstd") => "zstd",
            _ => "other",
        };
        self.content_type = content_type;
        self.encoding = encoding;
        self.content_length = response.content_length();
        let metadata =
            response_metadata::ResponseMetadata::parse(response.headers());
        tracing::debug!(
            event = "model_response_headers",
            client_request_id = self.client_request_id.as_deref(),
            server_request_id = metadata.request_id.as_deref(),
            retry_after_ms = metadata.retry_after_ms,
            retry_after_unix_seconds = metadata.retry_after_unix_seconds,
            ratelimit_remaining_requests = metadata.remaining_requests,
            ratelimit_limit_requests = metadata.limit_requests,
            ratelimit_reset_requests_ms = metadata.reset_requests_ms,
            ratelimit_remaining_tokens = metadata.remaining_tokens,
            ratelimit_limit_tokens = metadata.limit_tokens,
            ratelimit_reset_tokens_ms = metadata.reset_tokens_ms,
            http_status = response.status().as_u16(),
            http_version = ?response.version(),
            headers_ms = self.started.elapsed().as_millis() as u64,
            content_length = response.content_length(),
            content_type,
            content_encoding = encoding,
            "已收到模型响应头；只记录协议元数据"
        );
    }
    pub fn chunk(&mut self, size: usize) {
        self.last_chunk = Some(Instant::now());
        self.chunks = self.chunks.saturating_add(1);
        self.bytes = self.bytes.saturating_add(size as u64);
        self.first_byte_ms
            .get_or_insert(self.started.elapsed().as_millis() as u64);
        if self.bytes.saturating_sub(self.last_bytes) >= 1_048_576
            || self.last_progress.elapsed() >= Duration::from_secs(10)
        {
            tracing::debug!(
                event = "model_stream_progress",
                chunks = self.chunks,
                received_bytes = self.bytes,
                frames = self.frames,
                pending_bytes = self.pending,
                elapsed_ms = self.started.elapsed().as_millis() as u64,
                "模型传输仍在进行；不记录正文"
            );
            self.last_bytes = self.bytes;
            self.last_progress = Instant::now();
        }
    }
    pub fn transport(&self, error: &reqwest::Error, phase: &'static str) {
        let (chain, depth) = causes(error);
        let idle_ms = self
            .last_chunk
            .map(|time| time.elapsed().as_millis() as u64);
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        tracing::warn!(
            event = "model_transport_error",
            client_request_id = self.client_request_id.as_deref(),
            phase,
            timeout = error.is_timeout(),
            connect = error.is_connect(),
            request = error.is_request(),
            body = error.is_body(),
            decode = error.is_decode(),
            reason_chain = %chain,
            source_depth = depth,
            http_status = self.status,
            content_type = self.content_type,
            content_encoding = self.encoding,
            content_length = self.content_length,
            chunks = self.chunks,
            received_bytes = self.bytes,
            frames = self.frames,
            pending_bytes = self.pending,
            first_byte_ms = self.first_byte_ms,
            idle_ms,
            elapsed_ms,
            "模型传输失败；原因链仅保留固定标签"
        );
    }
    pub fn deadline(&self, phase: &'static str, timeout_ms: u64) {
        tracing::warn!(
            event = "model_transport_error",
            client_request_id = self.client_request_id.as_deref(),
            phase,
            timeout = true,
            timeout_ms,
            reason_chain = "configured_deadline",
            source_depth = 0,
            http_status = self.status,
            chunks = self.chunks,
            received_bytes = self.bytes,
            frames = self.frames,
            pending_bytes = self.pending,
            first_byte_ms = self.first_byte_ms,
            idle_ms = self
                .last_chunk
                .map(|time| time.elapsed().as_millis() as u64),
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            "模型阶段等待超过配置时限"
        );
    }
    pub fn protocol(&self, phase: &'static str, error_kind: &'static str) {
        tracing::warn!(
            event = "model_stream_protocol_error",
            client_request_id = self.client_request_id.as_deref(),
            phase,
            error_kind,
            http_status = self.status,
            chunks = self.chunks,
            received_bytes = self.bytes,
            frames = self.frames,
            pending_bytes = self.pending,
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            "模型流协议失败；不记录帧或错误正文"
        );
    }
}
impl Drop for StreamLog {
    fn drop(&mut self) {
        tracing::info!(
            event = "model_stream_stopped",
            client_request_id = self.client_request_id.as_deref(),
            completed = self.completed,
            http_status = self.status,
            chunks = self.chunks,
            received_bytes = self.bytes,
            frames = self.frames,
            pending_bytes = self.pending,
            first_byte_ms = self.first_byte_ms,
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            "模型流读取结束；completed仅在完整终态校验后为真"
        );
    }
}
fn causes(error: &reqwest::Error) -> (String, usize) {
    let mut labels = vec![];
    labels.push(
        if error.is_timeout() {
            "timeout"
        } else if error.is_connect() {
            "connect"
        } else if error.is_decode() {
            "decode"
        } else if error.is_body() {
            "body"
        } else {
            "request"
        }
        .to_string(),
    );
    let mut source = error.source();
    let mut depth = 0;
    while let Some(error) = source {
        if depth >= 8 {
            labels.push("depth_limit".into());
            break;
        }
        depth += 1;
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            labels.push(format!("io_{:?}", io.kind()));
        } else {
            let text = error.to_string().to_ascii_lowercase();
            let label =
                if text.contains("timed out") || text.contains("timeout") {
                    "timeout"
                } else if text.contains("reset") {
                    "connection_reset"
                } else if text.contains("incomplete")
                    || text.contains("unexpected eof")
                    || text.contains("before message length")
                    || text.contains("end of file")
                {
                    "incomplete_body"
                } else if text.contains("broken pipe") {
                    "broken_pipe"
                } else if text.contains("chunk") {
                    "chunked_transfer"
                } else if text.contains("decompress")
                    || text.contains("gzip")
                    || text.contains("brotli")
                {
                    "decompression"
                } else if text.contains("tls") || text.contains("certificate") {
                    "tls"
                } else if text.contains("body") {
                    "body"
                } else {
                    "unclassified"
                };
            labels.push(label.into());
        }
        source = error.source();
    }
    (labels.join(" > "), depth)
}

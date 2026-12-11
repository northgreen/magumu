//! 受管调用边缘：begin确认后才运行HTTP future，终态随后提交。
use super::*;
use std::{cell::RefCell, future::Future, rc::Rc};
#[path = "host.rs"]
mod host;
#[path = "client_inspection.rs"]
mod inspection;
#[path = "response_buffer.rs"]
mod response_buffer;

tokio::task_local! { static CORRELATION: AuditLink; }
/// 跨进程重启仍按墙钟纳秒分域，进程内单调递增的逻辑请求身份。
pub(crate) fn next_request() -> u64 {
    static NEXT: std::sync::OnceLock<std::sync::atomic::AtomicU64> =
        std::sync::OnceLock::new();
    NEXT.get_or_init(|| {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .min(u64::MAX as u128) as u64;
        std::sync::atomic::AtomicU64::new(seed)
    })
    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
/// 当前调用明确继承的来源；缺少来源保持空值。
pub fn correlation() -> AuditLink {
    CORRELATION.try_with(Clone::clone).unwrap_or_default()
}
/// 跨spawn_local边界时必须显式包装此future，避免来源串到其他请求。
pub async fn correlate<T>(
    source: AuditLink,
    future: impl Future<Output = T>,
) -> T {
    CORRELATION.scope(source, future).await
}

/// 单次传输的计数器；只累计计数，内存与响应长度无关。
#[derive(Clone, Default)]
pub struct Meter(
    Rc<RefCell<Progress>>,
    Option<(NetworkAuditClient, u64, CaptureMode, Purpose)>,
    Rc<RefCell<Frames>>,
);
#[derive(Default)]
struct Frames {
    items: Vec<Vec<u8>>,
    bytes: usize,
    failed: bool,
}
impl Meter {
    /// 返回应用层计数快照，供可移植边缘提交给同一宿主审计权威。
    /// 不包含请求正文、URL、头值或网络客户端句柄。
    pub fn progress(&self) -> Progress {
        self.0.borrow().clone()
    }
    /// 紧邻真实发送调用登记应用层字节数；不改变原始RequestBuilder。
    pub fn sending(&self, request: &reqwest::RequestBuilder) {
        let bytes = request
            .try_clone()
            .and_then(|request| request.build().ok())
            .and_then(|request| {
                request
                    .body()
                    .and_then(|body| body.as_bytes())
                    .map(|bytes| bytes.len() as u64)
            });
        let mut progress = self.0.borrow_mut();
        progress.send_invoked = true;
        progress.sent_bytes = bytes;
    }
    /// SSE完整JSON帧；body模式保留有界前缀，结束后重组或保存故障快照。
    pub async fn frame(&self, bytes: &[u8]) {
        let Some((client, id, mode, _)) = &self.1 else {
            return;
        };
        if *mode == CaptureMode::Structure {
            self.json(Direction::Response, bytes).await;
            return;
        }
        let failed = {
            let mut frames = self.2.borrow_mut();
            if frames.failed {
                return;
            }
            if frames.items.len() >= 1024
                || frames.bytes.saturating_add(bytes.len())
                    > response_buffer::MAX_BYTES
                || serde_json::from_slice::<serde_json::Value>(bytes).is_err()
            {
                frames.failed = true;
                true
            } else {
                frames.bytes += bytes.len();
                frames.items.push(bytes.to_vec());
                false
            }
        };
        if failed {
            let _ = client.content_gap(*id).await;
        }
    }
    async fn flush_frames(&self, completed: bool) {
        let Some((client, id, _, purpose)) = &self.1 else {
            return;
        };
        let frames = std::mem::take(&mut *self.2.borrow_mut());
        if frames.items.is_empty() && !frames.failed {
            return;
        }
        if completed && !frames.failed {
            let saved = client.capture_stream(*id, frames.items.clone()).await;
            if matches!(saved, Ok(Ok(()))) {
                return;
            }
        }
        // 故障与未知事件仍经原有正文脱敏；完整帧保留顺序和事件type。
        let _ = client.content_gap(*id).await;
        let snapshot = response_buffer::snapshot(
            frames.items,
            completed,
            frames.failed,
            *purpose,
        );
        self.value(Direction::Response, &snapshot).await;
    }
    /// 是否启用了此用途的安全结构采集。
    pub fn capturing(&self) -> bool {
        self.1.is_some()
    }
    /// 完整JSON帧；坏帧只设置缺口，原始字节没有落盘入口。
    pub async fn json(&self, direction: Direction, bytes: &[u8]) {
        let Some((client, id, _, _)) = &self.1 else {
            return;
        };
        if bytes.len() > 65536 {
            let _ = client.content_gap(*id).await;
            return;
        }
        let _ = client.capture(*id, direction, bytes.to_vec()).await;
    }
    /// 有界序列化请求对象，超额时只保存缺口。
    pub async fn value(&self, direction: Direction, value: &serde_json::Value) {
        let Some((client, id, _, _)) = &self.1 else {
            return;
        };
        let mut buffer = CaptureBuffer(Vec::new());
        if serde_json::to_writer(&mut buffer, value).is_err() {
            let _ = client.content_gap(*id).await;
            return;
        }
        let _ = client.capture(*id, direction, buffer.0).await;
    }
    /// 响应头到达，禁止传入任何头值。
    pub fn headers(&self, status: u16) {
        let mut progress = self.0.borrow_mut();
        progress.status = Some(status);
        progress.received_bytes = Some(0);
        progress.chunks = Some(0);
        progress.phase = "response_body".into();
    }
    /// 已经从原HTTP流消费的字节，计数不改变流内容。
    pub fn chunk(&self, bytes: usize) {
        let mut progress = self.0.borrow_mut();
        progress.chunks = Some(progress.chunks.unwrap_or(0).saturating_add(1));
        progress.received_bytes = Some(
            progress
                .received_bytes
                .unwrap_or(0)
                .saturating_add(bytes as u64),
        );
    }
}
/// 公开受管客户端；复用现有Application，禁止另建隐藏Runtime。
#[derive(Clone)]
pub struct Client {
    application: host::Host,
}
impl Client {
    /// 可信检视入口；每页查询复用同一core权限边界，零额外HTTP。
    pub async fn page(&self, after: u64, limit: u32) -> Result<Page> {
        let scope = self
            .application
            .scope("network.inspect", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            NetworkAuditClient::new(object, scope.context())
                .map_err(bridge)?
                .page(after, limit)
                .await
                .map_err(bridge)?
                .map_err(|_| Error::Io("network audit page unavailable".into()))
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|page| cleanup.map(|_| page))
    }
    /// Provider在原策略判定后追加决定，失败保持可查询gap。
    pub async fn retry(
        &self,
        source: &AuditLink,
        decision: RetryDecision,
    ) -> Result<()> {
        let Some(request) = source.request else {
            return Ok(());
        };
        let scope = self
            .application
            .scope("network.retry", vec![INTERFACE.into()])
            .await
            .map_err(|_| Error::NetworkAuditAfterSend)?;
        let result = async {
            let object = scope
                .require(INTERFACE)
                .await
                .map_err(|_| Error::NetworkAuditAfterSend)?;
            let client = NetworkAuditClient::new(object, scope.context())
                .map_err(|_| Error::NetworkAuditAfterSend)?;
            let mode = client
                .mode()
                .await
                .map_err(|_| Error::NetworkAuditAfterSend)?;
            let saved = client.retry(request, source.attempt, decision).await;
            if !matches!(saved, Ok(Ok(()))) && mode == Mode::Required {
                return Err(Error::NetworkAuditAfterSend);
            }
            Ok(())
        }
        .await;
        let cleanup = scope
            .close()
            .await
            .map_err(|_| Error::NetworkAuditAfterSend);
        result.and(cleanup)
    }
    /// 调用前宿主须安装network.audit/v1。
    pub fn new(application: Application) -> Self {
        Self {
            application: host::Host::Application(application),
        }
    }
    /// 工作域复用原应用身份、目录和受管审计作用域。
    pub fn in_domain(host: composition_host::LocalHost) -> Self {
        Self {
            application: host::Host::Domain(Box::new(host)),
        }
    }
    /// 每次真正HTTP请求独立调用；在重试循环内部调用此方法。
    /// endpoint只提取协议标签，原URL及哈希都不会进入审计。
    pub async fn observe<T, F: Future<Output = Result<T>>>(
        &self,
        purpose: Purpose,
        endpoint: &str,
        operation: impl FnOnce(Meter) -> F,
    ) -> Result<T> {
        let route = reqwest::Url::parse(endpoint)
            .ok()
            .map(|url| url.scheme().to_owned())
            .unwrap_or_default();
        let scope = self
            .application
            .scope("network.request", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            let client = NetworkAuditClient::new(object, scope.context())
                .map_err(bridge)?;
            let mode = client.mode().await.map_err(bridge)?;
            let mut source = correlation();
            source.request.get_or_insert_with(next_request);
            if source.attempt == 0 {
                source.attempt = 1;
            }
            let begin = client
                .begin(Start {
                    purpose,
                    route,
                    correlation: source,
                    sent_bytes: None,
                })
                .await;
            let id = match begin {
                Ok(Ok(id)) => Some(id),
                failure => {
                    let failure_kind = match failure {
                        Ok(Err(Failure::Storage)) => "Storage",
                        Ok(Err(Failure::Capacity)) => "Capacity",
                        Ok(Err(Failure::InvalidMetadata)) => "InvalidMetadata",
                        Ok(Err(Failure::Stale)) => "Stale",
                        _ => "Bridge",
                    };
                    tracing::warn!(
                        event = "network_audit_begin_failed",
                        failure_kind,
                        mode = ?mode,
                        "网络请求开始记录失败"
                    );
                    if mode == Mode::Required {
                        return Err(Error::NetworkAuditBeforeSend);
                    }
                    None
                }
            };
            let mut meter = Meter::default();
            if let Some(id) = id
                && client.captures(purpose).await.map_err(bridge)?
            {
                let capture_mode =
                    client.capture_mode().await.map_err(bridge)?;
                meter.1 = Some((client.clone(), id, capture_mode, purpose));
            }
            meter.0.borrow_mut().phase = "response_headers".into();
            let result = operation(meter.clone()).await;
            meter.flush_frames(result.is_ok()).await;
            if let Some(id) = id {
                let progress = meter.0.borrow().clone();
                let finished =
                    client.finish(id, outcome(&result), progress).await;
                if !matches!(finished, Ok(Ok(()))) && mode == Mode::Required {
                    return Err(Error::NetworkAuditAfterSend);
                }
            }
            result
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
}
struct CaptureBuffer(Vec<u8>);
impl std::io::Write for CaptureBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > 65536 {
            return Err(std::io::Error::other("audit capture limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// 可选原生适配器注入点；正式宿主始终注入Client，独立编解码测试可省略。
pub async fn observe<T, F: Future<Output = Result<T>>>(
    audit: Option<&Client>,
    purpose: Purpose,
    endpoint: &str,
    operation: impl FnOnce(Meter) -> F,
) -> Result<T> {
    match audit {
        Some(audit) => audit.observe(purpose, endpoint, operation).await,
        None => operation(Meter::default()).await,
    }
}
fn outcome<T>(result: &Result<T>) -> Outcome {
    match result {
        Ok(_) => Outcome::Completed,
        Err(Error::Cancelled) => Outcome::Cancelled,
        Err(Error::ModelHttp { .. }) => Outcome::HttpRejected,
        Err(Error::ModelTransport { .. }) => Outcome::Transport,
        Err(Error::ModelTimeout { .. }) => Outcome::Timeout,
        Err(_) => Outcome::Protocol,
    }
}

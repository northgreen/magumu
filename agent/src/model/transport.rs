//! 两个 HTTP Adapter 共用请求头时限、状态分类和错误体边界
use super::*;
use std::hash::{BuildHasher, Hasher};

/// 每个 HTTP attempt 从标准库随机种子取得独立的 UUID v4 关联标识。
fn client_request_id() -> String {
    let high = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    let low = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0x0fff,
        ((low >> 48) & 0x3fff) | 0x8000,
        low & 0xffff_ffff_ffff,
    )
}

impl HttpModel {
    pub(super) async fn post(
        &self,
        body: &Value,
        scope: Option<&str>,
        diagnostics: &mut crate::model_diagnostics::StreamLog,
        meter: &crate::network_audit::Meter,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response> {
        // 获取期间由凭据执行器处理取消并等待真实子进程回收。
        let key = self.key.get(cancel).await?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = self.send(body, scope, diagnostics, meter, key) => result,
        }
    }
    async fn send(
        &self,
        body: &Value,
        scope: Option<&str>,
        diagnostics: &mut crate::model_diagnostics::StreamLog,
        meter: &crate::network_audit::Meter,
        key: Option<String>,
    ) -> Result<reqwest::Response> {
        meter
            .value(crate::network_audit::Direction::Request, body)
            .await;
        let request_id = client_request_id();
        let mut http = crate::credentials::http::authorize(
            self.client.post(&self.endpoint).json(body),
            key.as_deref(),
        )?
        .header("X-Client-Request-Id", &request_id);
        if let Some(scope) = scope.filter(|_| self.cache.routing_headers) {
            if scope.is_empty()
                || scope.len() > 256
                || !scope.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte)
                })
            {
                return Err(Error::InvalidArguments("无效会话路由身份".into()));
            }
            http = http.header("session-id", scope).header("thread-id", scope);
        }
        diagnostics.request(request_id);
        meter.sending(&http);
        let result = crate::model_timeouts::wait(
            self.timeouts.response_headers_ms,
            crate::ModelTimeoutPhase::ResponseHeaders,
            http.send(),
        )
        .await?;
        let response = result.map_err(|error| {
            diagnostics.transport(&error, "response_headers");
            self.transport_error(&error)
        })?;
        meter.headers(response.status().as_u16());
        diagnostics.headers(&response);
        if !response.status().is_success() {
            return Err(self.http_error(response, diagnostics, meter).await);
        }
        Ok(response)
    }
    fn transport_error(&self, error: &reqwest::Error) -> Error {
        if error.is_timeout()
            && error.is_connect()
            && let Some(timeout_ms) = self.timeouts.connect_ms
        {
            return Error::ModelTimeout {
                phase: crate::ModelTimeoutPhase::Connect,
                timeout_ms,
            };
        }
        Error::ModelTransport {
            phase: if error.is_connect() {
                crate::ModelTimeoutPhase::Connect
            } else {
                crate::ModelTimeoutPhase::ResponseHeaders
            },
        }
    }
}

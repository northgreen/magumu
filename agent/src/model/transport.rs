//! 两个 HTTP Adapter 共用请求头时限、状态分类和错误体边界
use super::*;
impl HttpModel {
    pub(super) async fn post(
        &self,
        body: &Value,
        diagnostics: &mut crate::model_diagnostics::StreamLog,
        meter: &crate::network_audit::Meter,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response> {
        // 获取期间由凭据执行器处理取消并等待真实子进程回收。
        let key = self.key.get(cancel).await?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = self.send(body, diagnostics, meter, key) => result,
        }
    }
    async fn send(
        &self,
        body: &Value,
        diagnostics: &mut crate::model_diagnostics::StreamLog,
        meter: &crate::network_audit::Meter,
        key: Option<String>,
    ) -> Result<reqwest::Response> {
        meter
            .value(crate::network_audit::Direction::Request, body)
            .await;
        let mut http = self.client.post(&self.endpoint).json(body);
        if let Some(key) = key {
            let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|_| {
                    Error::Credential(crate::credentials::CredentialFailure::InvalidValue)
                })?;
            header.set_sensitive(true);
            http = http.header(reqwest::header::AUTHORIZATION, header);
        }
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

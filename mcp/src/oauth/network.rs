//! OAuth官方状态机的HTTP端口；每次目标解析应用相同地址策略和大小上限。
use crate::{HttpSettings, Lifecycle};
use rmcp::transport::auth::{
    OAuthHttpClient, OAuthHttpClientError, OAuthHttpClientFuture, OAuthHttpRequest,
};

/// 用于所有discovery/registration/code/refresh请求；可由可靠审计端口替换。
#[derive(Clone)]
pub struct Network {
    pub allow_private: bool,
}
impl OAuthHttpClient for Network {
    fn execute(&self, request: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(async move {
            let settings = HttpSettings {
                endpoint: request.request.uri().to_string(),
                allow_private: self.allow_private,
                bearer_env: None,
                lifecycle: Lifecycle::Initialize,
                startup_ms: 30_000,
            };
            let client = crate::http::client(&settings)
                .await
                .map_err(|error| Box::new(error) as OAuthHttpClientError)?;
            let (parts, body) = request.request.into_parts();
            let pending = client
                .request(parts.method, settings.endpoint)
                .headers(parts.headers)
                .body(body)
                .timeout(
                    request
                        .timeout
                        .unwrap_or(std::time::Duration::from_secs(30)),
                )
                .send();
            let mut response = pending.await.map_err(|_| failure())?;
            // 不把授权码或凭据重发到重定向目标；SDK会显式处理发现重定向。
            if response.status().is_redirection() {
                return Err(failure());
            }
            let mut result = http::Response::builder().status(response.status());
            *result.headers_mut().ok_or_else(failure)? = response.headers().clone();
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
                if bytes.len() + chunk.len() > 1024 * 1024 {
                    return Err(failure());
                }
                bytes.extend_from_slice(&chunk);
            }
            result.body(bytes).map_err(|_| failure())
        })
    }
}
fn failure() -> OAuthHttpClientError {
    Box::new(crate::Error::Authentication)
}

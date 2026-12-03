//! OAuth官方状态机的HTTP端口；每次目标解析应用相同地址策略和大小上限。
use crate::{HttpSettings, Lifecycle};
use rmcp::transport::auth::{
    OAuthHttpClient, OAuthHttpClientError, OAuthHttpClientFuture,
    OAuthHttpRequest,
};

/// 用于所有discovery/registration/code/refresh请求；可由可靠审计端口替换。
#[derive(Clone)]
pub struct Network {
    /// 可信用户是否允许内网或回环目标；每次OAuth请求仍单独解析和校验地址。
    pub allow_private: bool,
    /// 正式宿主的逐请求可靠审计端口；独立协议测试可明确省略。
    pub audit: Option<crate::audit::Port>,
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
            let receipt = if let Some(port) = &self.audit {
                let receipt = port
                    .begin(
                        magumu_orchestration::network_audit::Purpose::OAuth,
                        parts.uri.scheme_str().unwrap_or("").into(),
                        body.len() as u64,
                    )
                    .await
                    .map_err(|error| Box::new(error) as OAuthHttpClientError)?;
                receipt
                    .json(
                        magumu_orchestration::network_audit::Direction::Request,
                        body.clone(),
                    )
                    .await
                    .map_err(|_| failure())?;
                Some(receipt)
            } else {
                None
            };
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
            let successful = response.status().is_success();
            if let Some(receipt) = &receipt {
                receipt
                    .headers(response.status().as_u16())
                    .await
                    .map_err(|_| failure())?;
            }
            // 不把授权码或凭据重发到重定向目标；SDK会显式处理发现重定向。
            if response.status().is_redirection() {
                return Err(failure());
            }
            let mut result =
                http::Response::builder().status(response.status());
            *result.headers_mut().ok_or_else(failure)? =
                response.headers().clone();
            let mut bytes = Vec::new();
            while let Some(chunk) =
                response.chunk().await.map_err(|_| failure())?
            {
                if bytes.len() + chunk.len() > 1024 * 1024 {
                    return Err(failure());
                }
                bytes.extend_from_slice(&chunk);
                if let Some(receipt) = &receipt {
                    receipt.chunk(chunk.len()).await.map_err(|_| failure())?;
                }
            }
            if let Some(receipt) = receipt {
                // token字段只交原审计安全投影，凭据在其他响应采集前登记。
                if let Ok(value) =
                    serde_json::from_slice::<serde_json::Value>(&bytes)
                {
                    for name in ["access_token", "refresh_token", "id_token"] {
                        if let Some(token) = value[name].as_str() {
                            receipt
                                .secret(token.into())
                                .await
                                .map_err(|_| failure())?;
                        }
                    }
                }
                receipt
                    .json(
                        magumu_orchestration::network_audit::Direction::Response,
                        bytes.clone(),
                    )
                    .await
                    .map_err(|_| failure())?;
                let outcome = if successful {
                    magumu_orchestration::network_audit::Outcome::Completed
                } else {
                    magumu_orchestration::network_audit::Outcome::HttpRejected
                };
                receipt.finish(outcome).await.map_err(|_| failure())?;
            }
            result.body(bytes).map_err(|_| failure())
        })
    }
}
fn failure() -> OAuthHttpClientError {
    Box::new(crate::Error::Authentication)
}

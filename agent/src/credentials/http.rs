//! HTTP凭据边缘共用敏感请求头与取消排空。
use super::*;
use std::future::Future;

pub(crate) fn authorize(
    request: reqwest::RequestBuilder,
    key: Option<&str>,
) -> Result<reqwest::RequestBuilder> {
    let Some(key) = key else { return Ok(request) };
    let mut header =
        reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| failure(CredentialFailure::InvalidValue))?;
    header.set_sensitive(true);
    Ok(request.header(reqwest::header::AUTHORIZATION, header))
}

pub(crate) async fn cancelled<T>(
    cancel: &CancellationToken,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = work => result,
    }
}

/// 远程取消先唤醒本地token，再等待来源命令及HTTP资源真实收尾。
pub(crate) async fn controlled<T, F: Future<Output = Result<T>>>(
    control: &crate::components::control::CancellationServiceClient,
    work: impl FnOnce(CancellationToken) -> F,
) -> Result<T> {
    let cancel = CancellationToken::new();
    let operation = work(cancel.clone());
    tokio::pin!(operation);
    tokio::select! {
        biased;
        _ = control.wait() => {
            cancel.cancel();
            let _ = operation.await;
            Err(Error::Cancelled)
        }
        result = &mut operation => result,
    }
}

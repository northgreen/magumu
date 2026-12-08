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

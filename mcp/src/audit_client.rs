//! 官方SDK传输包装；每个POST/GET/DELETE独立审计，流终态随真实消费结束。
use crate::audit::{Port, Receipt};
use futures_util::{StreamExt, stream::BoxStream};
use http::{HeaderName, HeaderValue};
use magumu_orchestration::network_audit::{Direction, Outcome};
use rmcp::{
    model::ClientJsonRpcMessage,
    transport::streamable_http_client::{
        StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
        StreamableHttpResponseLimits,
    },
};
use std::{collections::HashMap, sync::Arc};
type Headers = HashMap<HeaderName, HeaderValue>;
type Events =
    BoxStream<'static, std::result::Result<sse_stream::Sse, sse_stream::Error>>;
type Result<T, E> = std::result::Result<T, StreamableHttpError<E>>;

/// C仍是官方SDK HTTP实现，所有边界限额逐项转交，绝无自动POST重试。
#[derive(Clone)]
pub struct Audited<C> {
    /// 官方SDK底层HTTP客户端；所有协议限额及发送参数逐项原样转交。
    pub inner: C,
    /// 宿主LocalSet的有界审计端口；begin确认后才准许真实发送。
    pub port: Port,
}
impl<C: StreamableHttpClient> Audited<C> {
    async fn begin(
        &self,
        uri: &str,
        body: &[u8],
        token: &Option<String>,
    ) -> Result<Receipt, C::Error> {
        let route = reqwest013::Url::parse(uri).map_err(|_| {
            StreamableHttpError::Io(std::io::Error::other("MCP URL无效"))
        })?;
        let receipt = self
            .port
            .message(route.scheme().into(), body)
            .await
            .map_err(audit_error)?;
        if let Some(token) = token {
            receipt.secret(token.clone()).await.map_err(audit_error)?;
        }
        if !body.is_empty() {
            receipt
                .json(Direction::Request, body.to_vec())
                .await
                .map_err(audit_error)?;
        }
        Ok(receipt)
    }
    async fn post(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, C::Error> {
        let bytes = serde_json::to_vec(&message)
            .map_err(StreamableHttpError::Deserialize)?;
        let expected = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|value| value.get("id").cloned());
        let receipt = self.begin(&uri, &bytes, &token).await?;
        let result = self
            .inner
            .post_message_with_response_limits(
                uri, message, session, token, headers, limits,
            )
            .await;
        match result {
            Ok(StreamableHttpPostResponse::Sse(stream, session)) => {
                Ok(StreamableHttpPostResponse::Sse(
                    audited_stream(stream, receipt, expected),
                    session,
                ))
            }
            Ok(StreamableHttpPostResponse::Json(message, session)) => {
                let bytes = serde_json::to_vec(&message)
                    .map_err(StreamableHttpError::Deserialize)?;
                receipt
                    .json(Direction::Response, bytes)
                    .await
                    .map_err(audit_error)?;
                receipt
                    .finish(Outcome::Completed)
                    .await
                    .map_err(audit_error)?;
                Ok(StreamableHttpPostResponse::Json(message, session))
            }
            Ok(response) => {
                receipt
                    .finish(Outcome::Completed)
                    .await
                    .map_err(audit_error)?;
                Ok(response)
            }
            Err(error) => {
                let _ = receipt.finish(classify(&error)).await;
                Err(error)
            }
        }
    }
}
fn audited_stream(
    stream: Events,
    receipt: Receipt,
    response: Option<serde_json::Value>,
) -> Events {
    Box::pin(futures_util::stream::unfold(
        (stream, Some(receipt), response),
        |(mut stream, mut receipt, response)| async move {
            match stream.next().await {
                Some(Ok(event)) => {
                    if let Some(data) = &event.data
                        && let Some(receipt) = &receipt
                        && receipt
                            .json(Direction::Response, data.as_bytes().to_vec())
                            .await
                            .is_err()
                    {
                        return Some((
                            Err(sse_stream::Error::Body(Box::new(
                                crate::Error::Protocol,
                            ))),
                            (stream, None, response),
                        ));
                    }
                    let terminal = response.is_some()
                        && event.data.as_ref().is_some_and(|data| {
                            serde_json::from_str::<serde_json::Value>(data)
                                .is_ok_and(|value| {
                                    value.get("id") == response.as_ref()
                                        && (value.get("result").is_some()
                                            || value.get("error").is_some())
                                })
                        });
                    if terminal && let Some(receipt) = receipt.take() {
                        let _ = receipt.finish(Outcome::Completed).await;
                    }
                    Some((Ok(event), (stream, receipt, response)))
                }
                Some(Err(error)) => {
                    if let Some(receipt) = receipt.take() {
                        let _ = receipt.finish(Outcome::Transport).await;
                    }
                    Some((Err(error), (stream, None, response)))
                }
                None => {
                    if let Some(receipt) = receipt.take() {
                        let outcome = if response.is_some() {
                            Outcome::Transport
                        } else {
                            Outcome::Completed
                        };
                        let _ = receipt.finish(outcome).await;
                    }
                    None
                }
            }
        },
    ))
}
fn audit_error<E: std::error::Error + Send + Sync + 'static>(
    _: crate::Error,
) -> StreamableHttpError<E> {
    StreamableHttpError::Io(std::io::Error::other("MCP可靠审计失败"))
}
fn classify<E: std::error::Error + Send + Sync + 'static>(
    error: &StreamableHttpError<E>,
) -> Outcome {
    match error {
        StreamableHttpError::AuthRequired(_)
        | StreamableHttpError::HttpStatus(_)
        | StreamableHttpError::InsufficientScope(_)
        | StreamableHttpError::SessionExpired => Outcome::HttpRejected,
        StreamableHttpError::Client(_)
        | StreamableHttpError::Io(_)
        | StreamableHttpError::Sse(_) => Outcome::Transport,
        _ => Outcome::Protocol,
    }
}
impl<C: StreamableHttpClient + Sync> StreamableHttpClient for Audited<C> {
    type Error = C::Error;
    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<StreamableHttpPostResponse, Self::Error> {
        self.post(
            uri,
            message,
            session,
            token,
            headers,
            StreamableHttpResponseLimits::default(),
        )
        .await
    }
    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
        size: usize,
    ) -> Result<StreamableHttpPostResponse, Self::Error> {
        let mut limits = StreamableHttpResponseLimits::default();
        limits.max_sse_event_size = size;
        self.post(uri, message, session, token, headers, limits)
            .await
    }
    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, Self::Error> {
        self.post(uri, message, session, token, headers, limits)
            .await
    }
    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<(), Self::Error> {
        let receipt = self.begin(&uri, &[], &token).await?;
        let result = self
            .inner
            .delete_session(uri, session, token, headers)
            .await;
        let outcome = result
            .as_ref()
            .map(|_| Outcome::Completed)
            .unwrap_or_else(classify);
        let saved = receipt.finish(outcome).await.map_err(audit_error);
        result.and(saved)
    }
    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<Events, Self::Error> {
        self.get_stream_with_max_sse_event_size(
            uri,
            session,
            last,
            token,
            headers,
            16 * 1024 * 1024,
        )
        .await
    }
    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: Headers,
        size: usize,
    ) -> Result<Events, Self::Error> {
        let receipt = self.begin(&uri, &[], &token).await?;
        match self
            .inner
            .get_stream_with_max_sse_event_size(
                uri, session, last, token, headers, size,
            )
            .await
        {
            Ok(stream) => Ok(audited_stream(stream, receipt, None)),
            Err(error) => {
                let _ = receipt.finish(classify(&error)).await;
                Err(error)
            }
        }
    }
}

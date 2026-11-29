//! 官方OAuth管理器在发送前取得token；HTTP响应失败绝不触发原工具重放。
use super::Authorized;
use futures_util::stream::BoxStream;
use http::{HeaderName, HeaderValue};
use rmcp::{
    model::ClientJsonRpcMessage,
    transport::{
        auth::AuthError,
        streamable_http_client::{
            StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
            StreamableHttpResponseLimits,
        },
    },
};
use std::{collections::HashMap, sync::Arc};

type Headers = HashMap<HeaderName, HeaderValue>;
type Events = BoxStream<'static, std::result::Result<sse_stream::Sse, sse_stream::Error>>;
type Result<T, E> = std::result::Result<T, StreamableHttpError<E>>;

/// 可靠审计客户端可作为inner传入；保持所有响应体/SSE限额不变。
#[derive(Clone)]
pub struct Transport<C> {
    /// 单次发送的官方HTTP客户端，可包原宿主审计；401直接交回调用方。
    pub inner: C,
    /// 每次请求发送前取得有效token的授权能力；登出即撤销后续token取得。
    pub authorization: Arc<Authorized>,
}
impl<C> Transport<C> {
    async fn token<E: std::error::Error + Send + Sync + 'static>(
        &self,
    ) -> Result<Option<String>, E> {
        self.authorization
            .token()
            .await
            .map(Some)
            .map_err(|_| StreamableHttpError::Auth(AuthError::AuthorizationRequired))
    }
}
impl<C: StreamableHttpClient + Sync> StreamableHttpClient for Transport<C> {
    type Error = C::Error;
    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<StreamableHttpPostResponse, Self::Error> {
        self.inner
            .post_message(uri, message, session, self.token().await?, headers)
            .await
    }
    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
        size: usize,
    ) -> Result<StreamableHttpPostResponse, Self::Error> {
        self.inner
            .post_message_with_max_sse_event_size(
                uri,
                message,
                session,
                self.token().await?,
                headers,
                size,
            )
            .await
    }
    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, Self::Error> {
        self.inner
            .post_message_with_response_limits(
                uri,
                message,
                session,
                self.token().await?,
                headers,
                limits,
            )
            .await
    }
    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<(), Self::Error> {
        self.inner
            .delete_session(uri, session, self.token().await?, headers)
            .await
    }
    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<Events, Self::Error> {
        self.inner
            .get_stream(uri, session, last, self.token().await?, headers)
            .await
    }
    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _: Option<String>,
        headers: Headers,
        size: usize,
    ) -> Result<Events, Self::Error> {
        self.inner
            .get_stream_with_max_sse_event_size(
                uri,
                session,
                last,
                self.token().await?,
                headers,
                size,
            )
            .await
    }
}

//! 官方OAuth状态机、PKCE和回环回调；URL仅供可信用户显示，从未自动开浏览器。
pub mod network;
pub mod store;
pub mod transport;
use crate::{Error, HttpSettings};
use rmcp::transport::auth::{
    AuthorizationManager, AuthorizationRequest, AuthorizationSession, CredentialStore,
    OAuthHttpClient,
};
use std::{path::PathBuf, sync::Arc, time::Duration};
use store::FileStore;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

/// 用户明确指定的OAuth客户端信息；没有client secret或token明文字段。
#[derive(
    Clone,
    Debug,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
    composition_compat::ComponentValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "mcp.oauth_settings", version = 1)]
pub struct Settings {
    /// 已注册的公开client_id；省略时由官方SDK动态注册。
    #[serde(default)]
    pub client_id: Option<String>,
    /// 用户明确授权的scope列表。
    #[serde(default)]
    pub scopes: Vec<String>,
}
/// 待用户授权的回环会话。drop立即关闭监听器且释放SDK内存state。
pub struct Pending {
    session: AuthorizationSession,
    listener: TcpListener,
    store: FileStore,
}
impl Pending {
    /// 创建官方PKCE授权，所有OAuth网络操作均可注入同一个审计端口。
    pub async fn begin(
        settings: &HttpSettings,
        oauth: &Settings,
        root: PathBuf,
        domain: &str,
        cancel: &CancellationToken,
        network: Arc<dyn OAuthHttpClient>,
    ) -> Result<Self, Error> {
        crate::http::endpoint(settings)?;
        let store = FileStore::new(root, domain).map_err(|_| Error::CredentialStorage)?;
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| Error::Callback)?;
        let redirect = format!(
            "http://{}/callback",
            listener.local_addr().map_err(|_| Error::Callback)?
        );
        let pending = async {
            let mut manager = AuthorizationManager::new_with_oauth_http_client(
                settings.endpoint.as_str(),
                network,
            )
            .await
            .map_err(|_| Error::Authentication)?;
            manager.set_credential_store(store.clone());
            let resolution = manager
                .resolve_metadata()
                .await
                .map_err(|_| Error::Authentication)?;
            if !resolution.source.is_discovered() {
                return Err(Error::Authentication);
            }
            let metadata = resolution.metadata;
            for url in [&metadata.authorization_endpoint, &metadata.token_endpoint] {
                secure(url)?;
            }
            if let Some(url) = &metadata.registration_endpoint {
                secure(url)?;
            }
            if !metadata
                .code_challenge_methods_supported
                .as_ref()
                .is_some_and(|methods| methods.iter().any(|method| method == "S256"))
            {
                return Err(Error::Authentication);
            }
            manager.set_metadata(metadata);
            let mut request = AuthorizationRequest::new(redirect).with_scopes(oauth.scopes.clone());
            if let Some(id) = &oauth.client_id {
                request = request.with_preregistered_client(id.clone());
            }
            let session = AuthorizationSession::new(manager, request)
                .await
                .map_err(|_| Error::Authentication)?;
            Ok(Self {
                session,
                listener,
                store,
            })
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = pending => result,
        }
    }
    /// 仅返回给发起授权的可信UI；调用方禁止记录或导出完整URL。
    pub fn authorization_url(&self) -> &str {
        self.session.get_authorization_url()
    }
    /// 最多等待120秒的本地回调；取消释放listener、state和未完成token请求。
    pub async fn finish(self, cancel: &CancellationToken) -> Result<Arc<Authorized>, Error> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(Duration::from_secs(120),
                self.receive()) => result.map_err(|_| Error::Callback)?,
        }
    }
    async fn receive(self) -> Result<Arc<Authorized>, Error> {
        let (mut socket, address) = self.listener.accept().await.map_err(|_| Error::Callback)?;
        if !address.ip().is_loopback() {
            return Err(Error::Callback);
        }
        let local = self.listener.local_addr().map_err(|_| Error::Callback)?;
        let request = header(&mut socket).await?;
        let url = callback(&request, &local.to_string())?;
        let expected =
            reqwest013::Url::parse(self.authorization_url()).map_err(|_| Error::Callback)?;
        let expected = expected
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, state)| state.into_owned())
            .ok_or(Error::Callback)?;
        let state = url
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, state)| state.into_owned())
            .ok_or(Error::Callback)?;
        if state != expected {
            let _ = reply(&mut socket, false).await;
            return Err(Error::Callback);
        }
        let _guard = self
            .store
            .exclusive()
            .await
            .map_err(|_| Error::CredentialStorage)?;
        let result = self.session.handle_callback_url(url.as_str()).await;
        let _ = reply(&mut socket, result.is_ok()).await;
        result.map_err(|_| Error::Authentication)?;
        Ok(Arc::new(Authorized {
            manager: Arc::new(self.session.auth_manager),
            store: self.store,
            cancelled: CancellationToken::new(),
            token_gate: tokio::sync::Mutex::new(()),
        }))
    }
}
/// 已授权能力，token只由SDK按请求读取和刷新；登出后禁止新请求。
pub struct Authorized {
    pub(crate) manager: Arc<AuthorizationManager>,
    store: FileStore,
    cancelled: CancellationToken,
    token_gate: tokio::sync::Mutex<()>,
}
impl Authorized {
    /// 用户显式open时恢复同服务器域的持久凭据；issuer变化由SDK撤销。
    pub async fn restore(
        settings: &HttpSettings,
        root: PathBuf,
        domain: &str,
        network: Arc<dyn OAuthHttpClient>,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<Self>>, Error> {
        let store = FileStore::new(root, domain).map_err(|_| Error::CredentialStorage)?;
        if store
            .load()
            .await
            .map_err(|_| Error::CredentialStorage)?
            .is_none()
        {
            return Ok(None);
        }
        let pending = async {
            let mut manager = AuthorizationManager::new_with_oauth_http_client(
                settings.endpoint.as_str(),
                network,
            )
            .await
            .map_err(|_| Error::Authentication)?;
            manager.set_credential_store(store.clone());
            let resolution = manager
                .resolve_metadata()
                .await
                .map_err(|_| Error::Authentication)?;
            if !resolution.source.is_discovered() {
                return Err(Error::Authentication);
            }
            secure(&resolution.metadata.authorization_endpoint)?;
            secure(&resolution.metadata.token_endpoint)?;
            manager.set_metadata(resolution.metadata);
            if !manager
                .initialize_from_store()
                .await
                .map_err(|_| Error::Authentication)?
            {
                return Ok(None);
            }
            Ok(Some(Arc::new(Self {
                manager: Arc::new(manager),
                store,
                cancelled: CancellationToken::new(),
                token_gate: tokio::sync::Mutex::new(()),
            })))
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = pending => result,
        }
    }
    /// 取得实际有效token，刷新由CredentialStore跨实例锁串行化。
    pub async fn token(&self) -> Result<String, Error> {
        if self.cancelled.is_cancelled() {
            return Err(Error::Cancelled);
        }
        tokio::select! {
            biased;
            _ = self.cancelled.cancelled() => Err(Error::Cancelled),
            result = async {
                let _guard = self.token_gate.lock().await;
                self.manager.get_access_token().await
                    .map_err(|_| Error::Authentication)
            } => result,
        }
    }
    /// 先拒绝新token取得，再等待刷新锁并删除私有持久凭据。
    pub async fn logout(&self) -> Result<(), Error> {
        self.cancelled.cancel();
        let _guard = self
            .store
            .exclusive()
            .await
            .map_err(|_| Error::CredentialStorage)?;
        self.store
            .clear()
            .await
            .map_err(|_| Error::CredentialStorage)
    }
}
fn secure(value: &str) -> Result<(), Error> {
    let url = reqwest013::Url::parse(value).map_err(|_| Error::Authentication)?;
    let loopback = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if (url.scheme() != "https" && !(url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Authentication);
    }
    Ok(())
}
async fn header(socket: &mut TcpStream) -> Result<String, Error> {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0; 1024];
        let size = socket.read(&mut chunk).await.map_err(|_| Error::Callback)?;
        if size == 0 || bytes.len() + size > 8192 {
            return Err(Error::Callback);
        }
        bytes.extend_from_slice(&chunk[..size]);
        if bytes.windows(4).any(|part| part == b"\r\n\r\n") {
            return String::from_utf8(bytes).map_err(|_| Error::Callback);
        }
    }
}
fn callback(request: &str, host: &str) -> Result<reqwest013::Url, Error> {
    let mut lines = request.lines();
    let mut first = lines.next().ok_or(Error::Callback)?.split_whitespace();
    if first.next() != Some("GET") {
        return Err(Error::Callback);
    }
    let target = first.next().ok_or(Error::Callback)?;
    if first.next() != Some("HTTP/1.1")
        || first.next().is_some()
        || !target.starts_with("/callback?")
    {
        return Err(Error::Callback);
    }
    let hosts: Vec<_> = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("host").then_some(value.trim())
        })
        .collect();
    if hosts != [host] {
        return Err(Error::Callback);
    }
    let url =
        reqwest013::Url::parse(&format!("http://{host}{target}")).map_err(|_| Error::Callback)?;
    let mut seen = std::collections::BTreeSet::new();
    for (key, _) in url.query_pairs() {
        if !seen.insert(key.into_owned()) {
            return Err(Error::Callback);
        }
    }
    Ok(url)
}
async fn reply(socket: &mut TcpStream, accepted: bool) -> Result<(), Error> {
    let status = if accepted {
        "200 OK"
    } else {
        "400 Bad Request"
    };
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\
        Connection: close\r\nCache-Control: no-store\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .map_err(|_| Error::Callback)
}

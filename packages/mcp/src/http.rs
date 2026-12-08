//! 官方HTTP传输：固定解析地址、禁止隐式代理和副作用重放。
use crate::{Error, Handler, HttpSettings, Lifecycle, Session};
use rmcp::{
    ClientLifecycleMode, ClientServiceExt,
    model::ProtocolVersion,
    transport::streamable_http_client::{
        StreamableHttpClient, StreamableHttpClientTransport,
        StreamableHttpClientTransportConfig,
    },
};
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// 解析端点，不接受能携带隐式凭据或跨协议解释的URL字段。
pub fn endpoint(settings: &HttpSettings) -> Result<reqwest013::Url, Error> {
    let url = reqwest013::Url::parse(&settings.endpoint)
        .map_err(|_| Error::InvalidSettings)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(1..=300_000).contains(&settings.startup_ms)
    {
        return Err(Error::InvalidSettings);
    }
    Ok(url)
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || octets[0] == 0
        || octets[0] >= 240
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 198 && matches!(octets[1], 18 | 19))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0))
}
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => {
            if let Some(ip) = ip.to_ipv4_mapped() {
                return public_v4(ip);
            }
            let segments = ip.segments();
            segments[0] & 0xe000 == 0x2000
                && !(segments[0] == 0x2001 && segments[1] == 0xdb8)
        }
    }
}

/// 构建官方SDK可用的reqwest0.13客户端；审计包装须复用此地址策略。
/// DNS只解析一次并固定到连接池，重定向由SDK按同源规则检查。
pub async fn client(
    settings: &HttpSettings,
) -> Result<reqwest013::Client, Error> {
    let url = endpoint(settings)?;
    let host = url.host_str().ok_or(Error::InvalidSettings)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url.port_or_known_default().ok_or(Error::InvalidSettings)?;
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| Error::Protocol)?
        .collect();
    if addresses.is_empty()
        || addresses.len() > 64
        || addresses.iter().any(|address| {
            let ip = address.ip();
            (!settings.allow_private && !public(ip))
                || ip.is_unspecified()
                || ip.is_multicast()
        })
        || (url.scheme() == "http"
            && addresses.iter().any(|address| !address.ip().is_loopback()))
    {
        return Err(Error::InvalidSettings);
    }
    reqwest013::Client::builder()
        .no_proxy()
        .redirect(reqwest013::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(30))
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| Error::InvalidSettings)
}

fn token(settings: &HttpSettings) -> Result<Option<String>, Error> {
    let Some(name) = &settings.bearer_env else {
        return Ok(None);
    };
    if !crate::environment_name(name) {
        return Err(Error::InvalidSettings);
    }
    let value = std::env::var(name)
        .map_err(|_| Error::MissingEnvironment(name.clone()))?;
    if value.trim().is_empty()
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(Error::InvalidSettings);
    }
    Ok(Some(value))
}

impl Session {
    /// 使用安全默认HTTP客户端；缺失凭据在发送请求前报错。
    pub async fn connect_http(
        settings: &HttpSettings,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        Self::connect_http_notifying(settings, cancel, Arc::new(Notify::new()))
            .await
    }
    pub(crate) async fn connect_http_notifying(
        settings: &HttpSettings,
        cancel: &CancellationToken,
        notify: Arc<Notify>,
    ) -> Result<Self, Error> {
        let _ = token(settings)?;
        let pending = client(settings);
        let client = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = pending => result?,
        };
        Self::connect_http_with_client(settings, client, cancel, notify).await
    }
    /// 注入真实SDK HTTP客户端以接可靠审计或OAuth；调用方必须保证DNS策略。
    /// 关闭404重新协商和POST重试，取消绝不重放工具副作用。
    pub async fn connect_http_with_client<C: StreamableHttpClient>(
        settings: &HttpSettings,
        client: C,
        cancel: &CancellationToken,
        notify: Arc<Notify>,
    ) -> Result<Self, Error> {
        let url = endpoint(settings)?;
        let mut config = StreamableHttpClientTransportConfig::with_uri(
            url.as_str().to_owned(),
        )
        .reinit_on_expired_session(false)
        .max_concurrent_requests(4)
        .max_error_response_size(0);
        config.auth_header = token(settings)?;
        let transport =
            StreamableHttpClientTransport::with_client(client, config);
        let changes = Arc::new(AtomicU64::new(0));
        let handler = Handler {
            changes: changes.clone(),
            notify,
        };
        let mode = match settings.lifecycle {
            Lifecycle::Initialize => ClientLifecycleMode::Initialize,
            Lifecycle::Discover => ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        };
        let pending = handler.serve_with_lifecycle(transport, mode);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(
                Duration::from_millis(settings.startup_ms), pending) => {
                match result {
                    Ok(Ok(service)) => Ok(Self { service, changes }),
                    Ok(Err(_)) => Err(Error::Protocol),
                    Err(_) => Err(Error::StartupTimeout),
                }
            }
        }
    }
}

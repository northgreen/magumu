//! 发现传输的私有连接投影；受管公开入口由模型工厂提供。
use super::DiscoverySettings;

pub(crate) struct Request {
    pub provider: String,
    pub provider_endpoint: String,
    pub settings: DiscoverySettings,
    pub api_key_env: Option<String>,
    pub api_key: Option<crate::credentials::CredentialSource>,
    pub timeouts: crate::ModelTimeouts,
}

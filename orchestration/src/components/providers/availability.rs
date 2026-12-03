//! Provider 装配状态；实际凭据获取归真实发送入口。
use crate::ProviderConfig;

/// 纯配置装配状态；来源获取错误在生成请求中以 Credential 返回。
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "agent.provider_readiness", version = 1)]
pub enum Readiness {
    /// 可进行装配，尚未代表网络请求成功。
    Ready,
    /// 兼容已有状态契约；惰性来源在装配时统一发布 Ready。
    MissingCredential(String),
}

/// 仅返回装配状态，来源由首次实际发送获取。
pub fn readiness(_provider: &ProviderConfig) -> Readiness {
    Readiness::Ready
}

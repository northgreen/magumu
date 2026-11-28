//! Provider 凭据就绪边界；状态只包含变量名，永远不携带凭据值。
use crate::ProviderConfig;

/// 当前进程环境中的凭据就绪性；未要求认证的 Provider 始终就绪。
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "agent.provider_readiness", version = 1)]
pub enum Readiness {
    /// 可进行装配，尚未代表网络请求成功。
    Ready,
    /// 声明的变量缺失、非 Unicode、为空或仅包含空白。
    MissingCredential(String),
}

/// 只读取当前进程环境；此函数永远不会执行 shell 或创建传输客户端。
pub fn readiness(provider: &ProviderConfig) -> Readiness {
    let Some(name) = &provider.api_key_env else {
        return Readiness::Ready;
    };
    if std::env::var(name).is_ok_and(|value| !value.trim().is_empty()) {
        Readiness::Ready
    } else {
        Readiness::MissingCredential(name.clone())
    }
}

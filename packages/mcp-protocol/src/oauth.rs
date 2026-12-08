//! OAuth 的公开配置合同；PKCE、令牌与网络实现留在可选模块。
/// 用户明确指定的公开 OAuth 客户端身份；没有 secret 或明文 token。
#[derive(
    Clone,
    Debug,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "mcp.oauth_settings", version = 1)]
pub struct Settings {
    /// 已注册的公开 client_id；省略时由官方 SDK 动态注册。
    #[serde(default)]
    pub client_id: Option<String>,
    /// 用户明确授权的 scope 列表。
    #[serde(default)]
    pub scopes: Vec<String>,
}

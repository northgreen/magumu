//! 资源与提示词的只读拥有型合同，外部文字绝无系统提示注入能力。
use composition_compat::{ComponentValue, PortableValue};
/// 用户可选条目，不包含执行或自动读取权限。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "mcp.material_entry", version = 1)]
pub struct Entry {
    /// 资源 URI 或提示词名称。
    pub name: String,
    /// 仅用于展示的标题。
    pub title: Option<String>,
    /// 作为数据展示的不可信说明。
    pub description: Option<String>,
    /// 提示词声明的参数名称。
    pub arguments: Vec<String>,
}
/// 目录页游标只能送回同一个服务器。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "mcp.material_page", version = 1)]
pub struct Page {
    /// 当前页条目。
    pub entries: Vec<Entry>,
    /// 服务端续页标识。
    pub next: Option<String>,
}
/// 明确选择的资源正文，URI 始终属于服务器域。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "mcp.resource_content", version = 1)]
pub struct ResourceContent {
    /// 远端资源 URI。
    pub uri: String,
    /// 声明的 MIME，仅作为元数据。
    pub mime: Option<String>,
    /// 原始文字正文。
    pub text: String,
}
/// 供用户检查和选择的提示词消息。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "mcp.prompt_message", version = 1)]
pub struct PromptMessage {
    /// 远端声明的角色，没有系统权限。
    pub role: String,
    /// 完整文字正文。
    pub text: String,
}

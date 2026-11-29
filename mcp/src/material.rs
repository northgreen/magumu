//! 显式资源和提示词选取；服务器文本始终是外部数据，绝无system注入。
use crate::bridge::{Bridge, protocol};
use composition_compat::ComponentValue;
use magumu_agent::{Error, Result};
use rmcp::model::{
    ContentBlock, GetPromptRequestParams, PaginatedRequestParams, ReadResourceRequestParams,
    ResourceContents,
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

/// 用户可选条目，不包含执行或自动读取权限。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "mcp.material_entry", version = 1)]
pub struct Entry {
    /// 资源URI或提示词名称；保持远端真实身份。
    pub name: String,
    /// 仅用于展示的标题。
    pub title: Option<String>,
    /// 不可信说明，仅作为数据展示。
    pub description: Option<String>,
    /// 提示词声明的参数名称，资源项为空。
    pub arguments: Vec<String>,
}
/// 资源与提示词目录页，游标只能送回同一个服务器。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "mcp.material_page", version = 1)]
pub struct Page {
    /// 当前页条目。
    pub entries: Vec<Entry>,
    /// 服务端续页标识。
    pub next: Option<String>,
}
/// 资源正文；未知载荷显式拒绝，文字不会当成本地文件路径。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "mcp.resource_content", version = 1)]
pub struct ResourceContent {
    /// 远端资源URI。
    pub uri: String,
    /// 声明的MIME，仅作为远端元数据。
    pub mime: Option<String>,
    /// 原始文字正文。
    pub text: String,
}
/// 已展开的提示词消息；角色保留，但仅供用户检查和选取。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "mcp.prompt_message", version = 1)]
pub struct PromptMessage {
    /// 远端声明的user/assistant角色，不授予system权限。
    pub role: String,
    /// 完整文字正文。
    pub text: String,
}

fn page(cursor: Option<String>) -> Option<PaginatedRequestParams> {
    cursor.map(|cursor| {
        let mut params = PaginatedRequestParams::default();
        params.cursor = Some(cursor);
        params
    })
}
impl Bridge {
    /// 列出一页资源，只返回元数据，保持URI为服务器域内标识。
    pub async fn resources(
        &self,
        server: &str,
        cursor: Option<String>,
        cancel: &CancellationToken,
    ) -> Result<Page> {
        let slot = self.slot(server)?;
        let guard = slot.read().await;
        let session = guard.as_ref().ok_or(Error::Interrupted)?;
        let result = session
            .resources(page(cursor), cancel)
            .await
            .map_err(protocol)?;
        Ok(Page {
            entries: result
                .resources
                .into_iter()
                .map(|resource| Entry {
                    name: resource.uri,
                    title: resource.title,
                    description: resource.description,
                    arguments: vec![],
                })
                .collect(),
            next: result.next_cursor,
        })
    }
    /// 读取用户明确选择的URI；未实现的二进制类型返回明确错误。
    pub async fn resource(
        &self,
        server: &str,
        uri: String,
        cancel: &CancellationToken,
    ) -> Result<Vec<ResourceContent>> {
        let slot = self.slot(server)?;
        let guard = slot.read().await;
        let session = guard.as_ref().ok_or(Error::Interrupted)?;
        let result = session
            .read_resource(ReadResourceRequestParams::new(uri), cancel)
            .await
            .map_err(protocol)?;
        result
            .contents
            .into_iter()
            .map(|content| match content {
                ResourceContents::TextResourceContents {
                    uri,
                    mime_type,
                    text,
                    ..
                } => Ok(ResourceContent {
                    uri,
                    mime: mime_type,
                    text,
                }),
                _ => Err(Error::InvalidOutput("MCP资源载荷类型尚未支持".into())),
            })
            .collect()
    }
    /// 查询提示词元数据；不会读取正文或修改角色提示词。
    pub async fn prompts(
        &self,
        server: &str,
        cursor: Option<String>,
        cancel: &CancellationToken,
    ) -> Result<Page> {
        let slot = self.slot(server)?;
        let guard = slot.read().await;
        let session = guard.as_ref().ok_or(Error::Interrupted)?;
        let result = session
            .prompts(page(cursor), cancel)
            .await
            .map_err(protocol)?;
        Ok(Page {
            entries: result
                .prompts
                .into_iter()
                .map(|prompt| Entry {
                    name: prompt.name,
                    title: prompt.title,
                    description: prompt.description,
                    arguments: prompt
                        .arguments
                        .unwrap_or_default()
                        .into_iter()
                        .map(|argument| argument.name)
                        .collect(),
                })
                .collect(),
            next: result.next_cursor,
        })
    }
    /// 展开用户明确指定的提示词；图片等未适配项整项拒绝，绝无静默丢失。
    pub async fn prompt(
        &self,
        server: &str,
        name: String,
        arguments: BTreeMap<String, String>,
        cancel: &CancellationToken,
    ) -> Result<Vec<PromptMessage>> {
        let slot = self.slot(server)?;
        let guard = slot.read().await;
        let session = guard.as_ref().ok_or(Error::Interrupted)?;
        let mut params = GetPromptRequestParams::new(name);
        params.arguments = Some(
            arguments
                .into_iter()
                .map(|(key, value)| (key, serde_json::Value::String(value)))
                .collect(),
        );
        let result = session.prompt(params, cancel).await.map_err(protocol)?;
        result
            .messages
            .into_iter()
            .map(|message| {
                let ContentBlock::Text(text) = message.content else {
                    return Err(Error::InvalidOutput("MCP提示词载荷类型尚未支持".into()));
                };
                Ok(PromptMessage {
                    role: match message.role {
                        rmcp::model::Role::User => "user",
                        rmcp::model::Role::Assistant => "assistant",
                    }
                    .into(),
                    text: text.text,
                })
            })
            .collect()
    }
}

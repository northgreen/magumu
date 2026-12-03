//! 显式资源和提示词选取；服务器文本始终是外部数据，绝无system注入。
use crate::bridge::{Bridge, protocol};
pub use magumu_mcp_protocol::material::{
    Entry, Page, PromptMessage, ResourceContent,
};
use magumu_orchestration::{Error, Result};
use rmcp::model::{
    ContentBlock, GetPromptRequestParams, PaginatedRequestParams,
    ReadResourceRequestParams, ResourceContents,
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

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
                _ => {
                    Err(Error::InvalidOutput("MCP资源载荷类型尚未支持".into()))
                }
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
                    return Err(Error::InvalidOutput(
                        "MCP提示词载荷类型尚未支持".into(),
                    ));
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

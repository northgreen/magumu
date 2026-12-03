//! 内置与动态部署共用唯一结果校验，附件导入只改变调用边缘。
use base64::Engine;
use magumu_orchestration::{ContentBlock, Error, ImageRef, Result, ToolOutput};
use rmcp::model::CallToolResult;

pub(crate) async fn convert<F, Fut>(
    result: CallToolResult,
    mut import: F,
) -> Result<ToolOutput>
where
    F: FnMut(Vec<u8>) -> Fut,
    Fut: std::future::Future<Output = Result<ImageRef>>,
{
    if result.is_error == Some(true) {
        return Err(Error::InvalidOutput("MCP远端工具报告isError".into()));
    }
    let mut value = serde_json::to_value(result)
        .map_err(|_| Error::InvalidOutput("MCP工具结果编码失败".into()))?;
    let mut content = Vec::new();
    for item in value["content"].as_array_mut().into_iter().flatten() {
        if !matches!(
            item["type"].as_str(),
            Some("text" | "image" | "resource_link" | "resource")
        ) {
            return Err(Error::InvalidOutput("MCP工具载荷类型尚未支持".into()));
        }
        if item["type"] != "image" {
            continue;
        }
        let encoded = item["data"]
            .as_str()
            .ok_or_else(|| Error::InvalidOutput("MCP图片缺少数据".into()))?;
        if encoded.len() > 12 * 1024 * 1024 {
            return Err(Error::InvalidOutput("MCP图片超过配额".into()));
        }
        let bytes =
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| Error::InvalidOutput("MCP图片编码无效".into()))?;
        let image = import(bytes).await?;
        if item["mimeType"] != image.mime {
            return Err(Error::InvalidOutput("MCP图片MIME与内容矛盾".into()));
        }
        // 二进制只入宿主附件，原结果结构保留同一个 ImageRef。
        item.as_object_mut().unwrap().remove("data");
        item["image"] = serde_json::to_value(&image)
            .map_err(|_| Error::InvalidOutput("MCP图片引用编码失败".into()))?;
        content.push(ContentBlock::Image { image });
    }
    Ok(ToolOutput { value, content })
}

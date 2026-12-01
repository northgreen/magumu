//! 图片只在供应商HTTP边界编码；工具图片显式适配为随后user视觉输入
use super::*;
#[cfg(test)]
mod tests;
use crate::ContentBlock;
use base64::Engine;
impl HttpModel {
    pub(super) fn image_url(&self, image: &crate::ImageRef) -> Result<String> {
        if !self.images {
            return Err(Error::InvalidArguments(
                "所选模型没有已确认的图片输入能力".into(),
            ));
        }
        let store = match &self.attachments {
            Some(store) => store.clone(),
            None => crate::AttachmentStore::user()?,
        };
        let bytes = store.read(image)?;
        Ok(format!(
            "data:{};base64,{}",
            image.mime,
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    }
    pub(super) fn check_images(&self, messages: &[Message]) -> Result<()> {
        let count = messages
            .iter()
            .flat_map(|m| &m.blocks)
            .filter(|b| matches!(b, ContentBlock::Image { .. }))
            .count();
        if count > crate::attachments::MAX_IMAGES {
            return Err(Error::InvalidArguments("单次请求图片超过8张".into()));
        }
        if count > 0 && !self.images {
            return Err(Error::InvalidArguments(
                "所选模型没有已确认的图片输入能力".into(),
            ));
        }
        Ok(())
    }
    pub(super) fn chat_messages(
        &self,
        messages: &[Message],
    ) -> Result<Vec<Value>> {
        self.encode_chat_messages(messages, true)
    }
    pub(super) fn encode_chat_messages(
        &self,
        messages: &[Message],
        payload: bool,
    ) -> Result<Vec<Value>> {
        self.check_images(messages)?;
        let mut result = Vec::new();
        let mut tool_images = Vec::new();
        for message in messages {
            if message.role != "tool" {
                result.append(&mut tool_images);
            }
            if message.replay.is_some() {
                return Err(Error::Protocol(
                    "Chat不能重放其他API的opaque状态".into(),
                ));
            }
            let mut value = json!({
                "role": message.role, "content": message.content
            });
            if !message.calls.is_empty() {
                value["tool_calls"] =
                    Value::Array(message.calls.iter().map(chat_call).collect());
            }
            if let Some(id) = &message.call_id {
                value["tool_call_id"] = json!(id);
            }
            if message.blocks.is_empty() {
                result.push(value);
                continue;
            }
            let mut content = vec![json!({
                "type": "text", "text": message.content
            })];
            for block in &message.blocks {
                content.push(match block {
                    ContentBlock::Text { text } => json!({
                        "type": "text", "text": text
                    }),
                    ContentBlock::Image { image } => json!({
                        "type": "image_url", "image_url": {
                            "url": if payload { self.image_url(image)? }
                                else { image.digest.clone() }, "detail": "auto"
                        }
                    }),
                });
            }
            if message.role == "tool" {
                // Chat的tool内容不接受image_url；保留原配对，再明确附上观察图片
                result.push(value);
                content[0] = json!({
                    "type": "text",
                    "text": format!("以下是工具调用 {} 的图片结果",
                        message.call_id.as_deref().unwrap_or(""))
                });
                tool_images.push(json!({"role": "user", "content": content}));
            } else if message.role == "user" {
                value["content"] = Value::Array(content);
                result.push(value);
            } else {
                return Err(Error::Protocol("附件只允许user/tool消息".into()));
            }
        }
        result.append(&mut tool_images);
        Ok(result)
    }
}
fn chat_call(call: &ToolCall) -> Value {
    json!({
        "id": call.id, "type": "function",
        "function": {
            "name": wire_name(&call.name),
            "arguments": call.arguments.to_string()
        }
    })
}

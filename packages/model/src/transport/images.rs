//! 图片只在供应商HTTP边界编码；工具图片显式适配为随后user视觉输入
use super::*;
use crate::projection::Part;
use base64::Engine;
impl HttpModel {
    pub(super) fn image_url(&self, image: &crate::ImageRef) -> Result<String> {
        if !self.images {
            return Err(Error::InvalidArguments(
                "所选模型没有已确认的图片输入能力".into(),
            ));
        }
        let store = self.attachments.as_ref().ok_or_else(|| {
            Error::InvalidArguments("图片缺少受管读取载荷".into())
        })?;
        let bytes = store.read(image)?;
        Ok(format!(
            "data:{};base64,{}",
            image.mime,
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    }
    pub(super) fn check_images(&self, messages: &[InputMessage]) -> Result<()> {
        self.check_image_count(image_count(messages))
    }
    pub(super) fn check_image_count(&self, count: usize) -> Result<()> {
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
        messages: &[InputMessage],
    ) -> Result<Vec<Value>> {
        self.check_images(messages)?;
        let mut result = Vec::new();
        let mut deferred = Vec::new();
        for message in messages {
            if message.role != "tool" {
                result.append(&mut deferred);
            }
            let (item, visual) = self.chat_item(message, true)?;
            result.push(item);
            deferred.extend(visual);
        }
        result.append(&mut deferred);
        Ok(result)
    }

    pub(super) fn chat_item(
        &self,
        message: &InputMessage,
        payload: bool,
    ) -> Result<(Value, Option<Value>)> {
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
            return Ok((value, None));
        }
        self.chat_blocks(message, payload, value)
    }

    fn chat_blocks(
        &self,
        message: &InputMessage,
        payload: bool,
        mut value: Value,
    ) -> Result<(Value, Option<Value>)> {
        let mut content = vec![json!({
            "type": "text", "text": message.content
        })];
        for block in &message.blocks {
            content.push(match block {
                Part::Text { text } => json!({
                    "type": "text", "text": text
                }),
                Part::Image { image } => json!({
                    "type": "image_url", "image_url": {
                        "url": if payload { self.image_url(image)? }
                            else { image.digest.clone() }, "detail": "auto"
                    }
                }),
            });
        }
        match message.role.as_str() {
            "tool" => {
                // Chat的tool内容不接受image_url；保留原配对，再明确附上观察图片
                content[0] = json!({
                    "type": "text",
                    "text": format!("以下是工具调用 {} 的图片结果",
                        message.call_id.as_deref().unwrap_or(""))
                });
                let visual = json!({"role": "user", "content": content});
                Ok((value, Some(visual)))
            }
            "user" => {
                value["content"] = Value::Array(content);
                Ok((value, None))
            }
            _ => Err(Error::Protocol("附件只允许user/tool消息".into())),
        }
    }
}
pub(super) fn image_count(messages: &[InputMessage]) -> usize {
    messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter(|part| matches!(part, Part::Image { .. }))
        .count()
}
fn chat_call(call: &FunctionCall) -> Value {
    json!({
        "id": call.id, "type": "function",
        "function": {
            "name": wire_name(&call.name),
            "arguments": call.arguments.to_string()
        }
    })
}

//! 仅 HTTP 边缘构造供应商 JSON；opaque 状态原域重放
use super::*;
impl ResponsesModel {
    pub(super) fn body(&self, request: &PreparedInput) -> Result<Value> {
        self.0.check_images(&request.messages)?;
        let mut input = Vec::new();
        for message in &request.messages {
            self.message(message, &mut input, true)?;
        }
        let mut body = json!({
            "model": self.0.model,
            "input": input,
            "stream": true,
            "store": false,
            "include": ["reasoning.encrypted_content"],
        });
        if let Some(limit) = request.output_limit {
            body["max_output_tokens"] = json!(limit);
        }
        if !request.tools.is_empty() {
            body["tools"] = Value::Array(
                request
                    .tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "type": "function",
                            "name": wire_name(&tool.name),
                            "description": tool.description,
                            "parameters": tool.input,
                            "strict": false,
                        })
                    })
                    .collect(),
            );
        }
        if let Some(parameters) = self.0.parameters.as_object() {
            for (key, value) in parameters {
                body[key] = value.clone();
            }
        }
        if let Some(thinking) = &request.thinking {
            if !body["reasoning"].is_object() {
                body["reasoning"] = json!({});
            }
            body["reasoning"]["effort"] = thinking.effort().into();
        }
        self.0.cache.apply(
            &mut body,
            &self.0.endpoint,
            &self.0.provider,
            crate::prompt_cache::audit_cache_scope(request.audit.as_ref())
                .as_deref(),
        )?;
        // Responses 的用量在终态中提供，禁止发送 Chat 的 stream_options
        body.as_object_mut().unwrap().remove("stream_options");
        Ok(body)
    }
    fn content(
        &self,
        message: &InputMessage,
        structured: bool,
        payload: bool,
    ) -> Result<Value> {
        if !structured && message.blocks.is_empty() {
            return Ok(json!(message.content));
        }
        let kind = if message.role == "assistant" {
            "output_text"
        } else {
            "input_text"
        };
        let mut parts = vec![json!({"type": kind, "text": message.content})];
        for block in &message.blocks {
            parts.push(match block {
                crate::projection::Part::Text { text } => json!({
                    "type": kind, "text": text
                }),
                crate::projection::Part::Image { image } => {
                    if !matches!(message.role.as_str(), "user" | "tool") {
                        return Err(Error::Protocol(
                            "附件只允许user/tool消息".into(),
                        ));
                    }
                    json!({
                        "type": "input_image", "detail": "auto",
                        "image_url": if payload { self.0.image_url(image)? }
                            else { image.digest.clone() }
                    })
                }
            });
        }
        Ok(Value::Array(parts))
    }
    pub(in crate::transport) fn message(
        &self,
        message: &InputMessage,
        input: &mut Vec<Value>,
        payload: bool,
    ) -> Result<()> {
        if let Some(replay) = &message.replay {
            replay.validate(&self.domain())?;
            input.extend(replay.projected_items(&message.content));
            return Ok(());
        }
        if message.role == "tool" {
            input.push(json!({
                "type": "function_call_output",
                "call_id": message.call_id,
                "output": self.content(message, false, payload)?,
            }));
            return Ok(());
        }
        if !message.content.is_empty() || !message.blocks.is_empty() {
            input.push(json!({
                "role": message.role,
                "content": self.content(message, true, payload)?,
            }));
        }
        for call in &message.calls {
            input.push(json!({
                "type": "function_call",
                "call_id": call.id,
                "name": wire_name(&call.name),
                "arguments": call.arguments.to_string(),
            }));
        }
        Ok(())
    }
}

//! 固定公式与冻结发送字段，图片保留独立模态预算。
use super::*;
use sha2::{Digest, Sha256};

/// h(s) = ceil(ASCII / 4 + 中文 UTF-8 字节 / 4.5 + 其余标量 * 1.5)。
pub fn text_tokens(text: &str) -> usize {
    round_units(text_units(text))
}
fn round_units(units: usize) -> usize {
    units.div_ceil(36)
}
fn text_units(text: &str) -> usize {
    text.chars().fold(0usize, |sum, ch| {
        let units = if ch.is_ascii() {
            9
        } else if is_chinese(ch) {
            ch.len_utf8() * 8
        } else {
            54
        };
        sum.saturating_add(units)
    })
}
/// 汉字扩展 A-I、兼容汉字、CJK 标点、全角标点；emoji 保持独立分支。
fn is_chinese(ch: char) -> bool {
    matches!(ch as u32,
        0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff
        | 0x20000..=0x2ee5f | 0x2f800..=0x2fa1f
        | 0x30000..=0x323af | 0x3000..=0x303f
        | 0xff01..=0xff0f | 0xff1a..=0xff20
        | 0xff3b..=0xff40 | 0xff5b..=0xff65)
}

/// 只保存固定大小摘要与计数；校准缓存持有此值，正文归原请求所有。
#[derive(Clone)]
pub struct Input {
    pub(crate) base: usize,
    pub(crate) items: Vec<([u8; 32], usize)>,
    pub(crate) domain: [u8; 32],
    pub(crate) complete: bool,
    pub(crate) images: bool,
}
fn digest(value: &Value) -> [u8; 32] {
    Sha256::digest(value.to_string().as_bytes()).into()
}
fn content_units(value: &Value) -> usize {
    match value {
        Value::String(text) => text_units(text),
        Value::Array(values) => values.iter().map(content_units).sum(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| match key.as_str() {
                "role" | "type" | "annotations" | "image_url" | "detail"
                | "strict" => 0,
                "parameters" => text_units(&value.to_string()),
                _ => content_units(value),
            })
            .sum(),
        _ => 0,
    }
}
impl Input {
    pub(crate) fn encoded(
        messages: Vec<Value>,
        tools: Vec<Value>,
        images: usize,
        complete: bool,
    ) -> Self {
        let tool_cost: usize = tools.iter().map(content_units).sum();
        // 稳定规则变化使校准域冷启动，运行期尾部变化只影响前缀锚点。
        let systems: Vec<_> = messages
            .iter()
            .filter(|message| {
                matches!(message["role"].as_str(), Some("system" | "developer"))
            })
            .collect();
        let domain = digest(&json!([
            tools,
            systems,
            images > 0,
            "formula-3.2-cjk-bytes",
        ]));
        let mut items: Vec<_> = messages
            .iter()
            .map(|value| {
                (digest(value), content_units(value).saturating_add(108))
            })
            .collect();
        if images > 0 {
            items.push((
                digest(&json!({"images": images})),
                images.saturating_mul(36),
            ));
        }
        Self {
            base: round_units(
                items
                    .iter()
                    .map(|(_, cost)| cost)
                    .sum::<usize>()
                    .saturating_add(tool_cost),
            ),
            items,
            domain,
            complete,
            images: images > 0,
        }
    }
    pub(crate) fn portable(input: &TokenInput) -> Result<Self> {
        if let TokenInput::Text(text) = input {
            return Ok(Self {
                base: text_tokens(text),
                items: Vec::new(),
                domain: [0; 32],
                complete: false,
                images: false,
            });
        }
        let (messages, tools, complete) = parts(input);
        let values = messages
            .iter()
            .flat_map(|message| {
                if let Some(replay) = &message.replay {
                    return replay.projected_items(&message.content);
                }
                let blocks: Vec<_> = message
                    .blocks
                    .iter()
                    .map(|block| match block {
                        crate::ContentBlock::Text { text } => {
                            json!({"text": text})
                        }
                        crate::ContentBlock::Image { image } => json!({
                            "image_url": image.digest,
                        }),
                    })
                    .collect();
                vec![json!({
                    "role": message.role, "content": message.content,
                    "blocks": blocks, "call_id": message.call_id,
                    "calls": message.calls.iter().map(|call| json!({
                        "id": call.id, "name": wire_name(&call.name),
                        "arguments": call.arguments.to_string(),
                    })).collect::<Vec<_>>(),
                })]
            })
            .collect();
        Ok(Self::encoded(
            values,
            tool_values(tools),
            crate::attachments::image_tokens(messages),
            complete,
        ))
    }
}
pub(crate) fn parts(input: &TokenInput) -> (&[Message], &[ToolSpec], bool) {
    match input {
        TokenInput::Messages(messages) => (messages, &[], false),
        TokenInput::Tools(tools) => (&[], tools, false),
        TokenInput::Request { messages, tools } => (messages, tools, true),
        TokenInput::Text(_) => (&[], &[], false),
    }
}
pub(crate) fn tool_values(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "name": wire_name(&tool.name), "description": tool.description,
                "parameters": tool.input,
            })
        })
        .collect()
}
/// 分项归因只取实际文字成本，图片在独立分项保留。
pub(crate) fn message_weight(message: &Message) -> usize {
    let mut text = message.clone();
    text.blocks
        .retain(|block| matches!(block, crate::ContentBlock::Text { .. }));
    Input::portable(&TokenInput::Messages(vec![text]))
        .map_or(0, |input| input.base)
}
pub(crate) fn tool_weight(tool: &ToolSpec) -> usize {
    round_units(
        tool_values(std::slice::from_ref(tool))
            .iter()
            .map(content_units)
            .sum(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #[test]
        fn rational_formula_accumulates_before_rounding(
            ascii in 0usize..1024, chinese in 0usize..1024,
            emoji in 0usize..1024,
        ) {
            let text = format!("{}{}{}", "a".repeat(ascii),
                "汉".repeat(chinese), "😀".repeat(emoji));
            let units = ascii * 9 + chinese * 24 + emoji * 54;
            prop_assert_eq!(text_tokens(&text), units.div_ceil(36));
        }
        #[test]
        fn host_message_metadata_has_zero_cost(body in ".{0,100}") {
            let message = Message::text("user", &body);
            let before = Input::portable(&TokenInput::Messages(
                vec![message.clone()])).unwrap();
            let mut changed = message;
            changed.recorded_at_ms = Some(u64::MAX);
            let after = Input::portable(&TokenInput::Messages(
                vec![changed])).unwrap();
            prop_assert_eq!(before.base, after.base);
            prop_assert_eq!(before.items, after.items);
        }
    }
}

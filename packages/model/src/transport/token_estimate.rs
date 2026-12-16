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

/// 保存校准所需的有界前缀、域指纹与完整计数；正文归原请求所有。
#[derive(Clone, PartialEq, Eq)]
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
/// Largest input that can become a calibration anchor.
pub(crate) const MAX_ANCHOR_ITEMS: usize = 4096;

/// Accumulates ordered, protocol-encoded items before rounding once.
pub(super) struct EncodedAccumulator {
    encoded: EncodedItems,
    tool_units: usize,
    domain: Sha256,
    has_systems: bool,
}
impl EncodedAccumulator {
    pub(super) fn new(tools: Vec<Value>) -> Self {
        let tool_units = tools.iter().map(content_units).sum();
        let mut domain = Sha256::new();
        // Match the compact JSON domain [tools, systems, has_images, formula].
        domain.update(b"[");
        domain.update(Value::Array(tools).to_string());
        domain.update(b",[");
        Self {
            encoded: EncodedItems::default(),
            tool_units,
            domain,
            has_systems: false,
        }
    }

    pub(super) fn extend<'a>(
        &mut self,
        items: impl IntoIterator<Item = &'a Value>,
    ) {
        for item in items {
            let system =
                matches!(item["role"].as_str(), Some("system" | "developer"));
            if !system {
                self.encoded.push(item);
                continue;
            }
            let encoded = item.to_string();
            if self.has_systems {
                self.domain.update(b",");
            }
            self.domain.update(encoded.as_bytes());
            self.has_systems = true;
            self.encoded.record(
                item_units(item),
                Sha256::digest(encoded.as_bytes()).into(),
            );
        }
    }

    pub(super) fn flush_deferred(&mut self, deferred: &mut EncodedItems) {
        self.encoded.units = self
            .encoded
            .units
            .saturating_add(std::mem::take(&mut deferred.units));
        let available = MAX_ANCHOR_ITEMS + 1 - self.encoded.items.len();
        self.encoded
            .items
            .extend(deferred.items.drain(..).take(available));
        if self.encoded.items.len() > MAX_ANCHOR_ITEMS {
            self.encoded.items[MAX_ANCHOR_ITEMS] = ([0; 32], 0);
        }
    }

    pub(super) fn finish(mut self, images: usize, complete: bool) -> Input {
        if images > 0 {
            let units = images.saturating_mul(36);
            self.encoded
                .record(units, digest(&json!({"images": images})));
            self.domain.update(b"],true,");
        } else {
            self.domain.update(b"],false,");
        }
        self.domain.update(b"\"formula-3.2-cjk-bytes\"]");
        Input {
            base: round_units(
                self.encoded.units.saturating_add(self.tool_units),
            ),
            items: self.encoded.items,
            domain: self.domain.finalize().into(),
            complete,
            images: images > 0,
        }
    }
}
#[derive(Default)]
pub(super) struct EncodedItems {
    items: Vec<([u8; 32], usize)>,
    units: usize,
}
impl EncodedItems {
    pub(super) fn push(&mut self, item: &Value) {
        let fingerprint = if self.items.len() < MAX_ANCHOR_ITEMS {
            digest(item)
        } else {
            [0; 32]
        };
        self.record(item_units(item), fingerprint);
    }

    fn record(&mut self, units: usize, fingerprint: [u8; 32]) {
        self.units = self.units.saturating_add(units);
        if self.items.len() < MAX_ANCHOR_ITEMS {
            self.items.push((fingerprint, units));
        } else if self.items.len() == MAX_ANCHOR_ITEMS {
            // Keep an overflow marker so this request cannot become an anchor
            // or compare equal to a shorter one. Its prefix remains usable.
            self.items.push(([0; 32], 0));
        }
    }
}
fn item_units(item: &Value) -> usize {
    content_units(item).saturating_add(108)
}
impl Input {
    /// Uncalibrated portable cost of this frozen snapshot.
    pub fn base(&self) -> usize {
        self.base
    }
    #[cfg(test)]
    fn encoded(
        messages: Vec<Value>,
        tools: Vec<Value>,
        images: usize,
        complete: bool,
    ) -> Self {
        let mut accumulator = EncodedAccumulator::new(tools);
        accumulator.extend(&messages);
        accumulator.finish(images, complete)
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
        let mut accumulator = EncodedAccumulator::new(tool_values(tools));
        for message in messages {
            if let Some(replay) = &message.replay {
                accumulator.extend(&replay.projected_items(&message.content));
            } else {
                accumulator.extend([&portable_message(message)]);
            }
        }
        let images = crate::attachments::image_tokens(messages);
        Ok(accumulator.finish(images, complete))
    }
}
fn portable_message(message: &InputMessage) -> Value {
    let blocks: Vec<_> = message
        .blocks
        .iter()
        .map(|block| match block {
            crate::projection::Part::Text { text } => json!({"text": text}),
            crate::projection::Part::Image { image } => json!({
                "image_url": image.digest,
            }),
        })
        .collect();
    let calls: Vec<_> = message
        .calls
        .iter()
        .map(|call| {
            json!({
                "id": call.id, "name": wire_name(&call.name),
                "arguments": call.arguments.to_string(),
            })
        })
        .collect();
    json!({
        "role": message.role, "content": message.content,
        "blocks": blocks, "call_id": message.call_id, "calls": calls,
    })
}
pub(crate) fn parts(
    input: &TokenInput,
) -> (&[InputMessage], &[Function], bool) {
    match input {
        TokenInput::Messages(messages) => (messages, &[], false),
        TokenInput::Tools(tools) => (&[], tools, false),
        TokenInput::Request { messages, tools } => (messages, tools, true),
        TokenInput::Text(_) => (&[], &[], false),
    }
}
pub(crate) fn tool_values(tools: &[Function]) -> Vec<Value> {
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
pub(crate) fn message_weight(message: &InputMessage) -> usize {
    let mut text = message.clone();
    text.blocks
        .retain(|block| matches!(block, crate::projection::Part::Text { .. }));
    Input::portable(&TokenInput::Messages(vec![text]))
        .map_or(0, |input| input.base)
}
pub(crate) fn tool_weight(tool: &Function) -> usize {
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
    fn legacy_encoded(
        messages: &[Value],
        tools: &[Value],
        images: usize,
        complete: bool,
    ) -> Input {
        let systems: Vec<_> = messages
            .iter()
            .filter(|item| {
                matches!(item["role"].as_str(), Some("system" | "developer"))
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
            .map(|item| (digest(item), content_units(item).saturating_add(108)))
            .collect();
        if images > 0 {
            items.push((
                digest(&json!({"images": images})),
                images.saturating_mul(36),
            ));
        }
        let tool_cost = tools.iter().map(content_units).sum();
        let units = items.iter().map(|(_, units)| units).sum::<usize>();
        Input {
            base: round_units(units.saturating_add(tool_cost)),
            items,
            domain,
            complete,
            images: images > 0,
        }
    }

    fn encoded_items() -> impl Strategy<Value = Vec<Value>> {
        let role = prop::sample::select(vec![
            "system",
            "developer",
            "user",
            "assistant",
            "tool",
        ]);
        prop::collection::vec((role, "[a-z]{0,10}", any::<bool>()), 0..24)
            .prop_map(|items| {
                items.into_iter().map(|(role, text, image)| {
                    let mut content = vec![json!({
                        "type": "text", "text": format!("{text}\n\"汉𠀀😀é"),
                    })];
                    if image && matches!(role, "user" | "tool") {
                        content.push(json!({
                            "type": "input_image", "image_url": text,
                        }));
                    }
                    json!({"role": role, "content": content})
                }).collect()
            })
    }

    #[test]
    fn long_input_keeps_exact_count_with_bounded_calibration_prefix() {
        use crate::calculation::{Calibration, Sample};

        for images in [0, 1024] {
            let message = json!({"role": "user", "content": "abc汉😀"});
            let messages = vec![message; 2 * MAX_ANCHOR_ITEMS];
            let split = MAX_ANCHOR_ITEMS;
            let expected = legacy_encoded(&messages, &[], images, true);
            let prefix = legacy_encoded(&messages[..split], &[], images, true);
            let actual = Input::encoded(messages, vec![], images, true);
            assert_eq!(actual.base, expected.base);
            assert_eq!(actual.domain, expected.domain);
            assert_eq!(actual.items.len(), split + 1);
            assert_eq!(actual.items[..split], expected.items[..split]);

            let mut calibration = Calibration::default();
            let mut sample = Sample::default();
            sample.usage((expected.base * 3) as u64);
            sample.finish(true);
            calibration.observe(actual.clone(), sample);
            assert_eq!(calibration.estimate(&actual), actual.base);

            let mut sample = Sample::default();
            sample.usage((prefix.base * 2 - 1) as u64);
            sample.finish(true);
            // With images, the final image item counts toward the anchor cap.
            let anchor = if images == 0 {
                prefix
            } else {
                legacy_encoded(
                    &[json!({"role":"user","content":"seed"})],
                    &[],
                    images,
                    true,
                )
            };
            calibration.observe(anchor, sample);
            assert_eq!(
                calibration.estimate(&actual),
                calibration.estimate(&expected)
            );
        }
    }

    proptest! {
        #[test]
        fn encoded_batches_match_legacy(
            items in encoded_items(),
            tools in prop::collection::vec("[a-z]{1,8}", 0..4),
            split_a in 0usize..24,
            split_b in 0usize..24,
            complete in any::<bool>(),
        ) {
            let tools: Vec<_> = tools
                .into_iter()
                .map(|name| {
                    json!({
                        "name": name,
                        "description": "测试😀",
                        "parameters": {"type": "object"},
                    })
                })
                .collect();
            let images = items
                .iter()
                .filter(|item| item["content"][1]["type"] == "input_image")
                .count();
            let first = split_a.min(split_b).min(items.len());
            let second = split_a.max(split_b).min(items.len());
            let mut accumulator = EncodedAccumulator::new(tools.clone());
            let empty: &[Value] = &[];
            for batch in [
                empty,
                &items[..first],
                empty,
                &items[first..second],
                &items[second..],
                empty,
            ] {
                accumulator.extend(batch);
            }
            let expected = legacy_encoded(&items, &tools, images, complete);
            let batched = accumulator.finish(images, complete);
            let one_shot = Input::encoded(items, tools, images, complete);
            for actual in [batched, one_shot] {
                prop_assert_eq!(actual.base, expected.base);
                prop_assert_eq!(&actual.items, &expected.items);
                prop_assert_eq!(actual.domain, expected.domain);
                prop_assert_eq!(actual.complete, expected.complete);
                prop_assert_eq!(actual.images, expected.images);
            }
        }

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
    }
}

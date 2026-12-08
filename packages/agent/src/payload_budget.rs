//! 借用遍历全部保存载荷；限额耗尽时提前返回，避免编码与大块复制。
use crate::content::ContentBlock;
use crate::execution::{CallFailure, CallResult, FailureKind};
use crate::model::ModelEvent;
use composition_compat::Data;

pub(crate) const MAX_PAYLOAD_BYTES: usize = 2_097_152;
struct Counter {
    remaining: usize,
}
impl Counter {
    fn add(&mut self, bytes: usize) -> CallResult<()> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or_else(limit)?;
        Ok(())
    }
    fn data(&mut self, data: &Data, depth: usize) -> CallResult<()> {
        if depth > 64 {
            return Err(limit());
        }
        // 每个节点至少计一字节，空容器与 null 也消耗有界预算。
        self.add(1)?;
        match data {
            Data::Null => Ok(()),
            Data::Bool(_) => self.add(1),
            Data::Integer(_) | Data::Unsigned(_) | Data::Float(_) => {
                self.add(8)
            }
            Data::String(text) => self.add(text.len()),
            Data::Bytes(bytes) => self.add(bytes.len()),
            Data::List(values) => {
                for value in values {
                    self.data(value, depth + 1)?;
                }
                Ok(())
            }
            Data::Map(values) => {
                for (key, value) in values {
                    self.add(key.len())?;
                    self.data(value, depth + 1)?;
                }
                Ok(())
            }
        }
    }
    fn content(&mut self, block: &ContentBlock) -> CallResult<()> {
        // 每个保存块占用结构预算，空文本也无法无限扩张消息数组。
        self.add(1)?;
        match block {
            ContentBlock::Text(text) | ContentBlock::Reasoning(text) => {
                self.add(text.len())
            }
            ContentBlock::Data(data) => self.data(data, 0),
            ContentBlock::Image(image) => {
                self.add(16)?;
                self.add(image.digest.len())?;
                self.add(image.mime.len())?;
                self.add(image.source.len())
            }
        }
    }
    fn event(&mut self, event: &ModelEvent) -> CallResult<()> {
        match event {
            ModelEvent::Delta(text) => self.add(text.len()),
            ModelEvent::Content(block) => self.content(block),
            ModelEvent::Call(call) => {
                self.add(call.id.0.len())?;
                self.add(call.tool.len())?;
                self.data(&call.arguments, 0)
            }
            ModelEvent::Replay(replay) => {
                self.add(replay.domain.len())?;
                self.data(&replay.value, 0)
            }
            ModelEvent::Finish(finish) => self.add(
                finish.raw_reason.as_ref().map_or(0, |reason| reason.len()),
            ),
            ModelEvent::Usage(usage) => {
                self.add(16)?;
                for counter in
                    [usage.cache_read, usage.cache_write, usage.reasoning]
                {
                    self.add(if counter.is_some() { 9 } else { 1 })?;
                }
                Ok(())
            }
        }
    }
}
pub(crate) fn measure(
    event: &ModelEvent,
    available: usize,
) -> CallResult<usize> {
    let mut counter = Counter {
        remaining: available,
    };
    counter.event(event)?;
    Ok(available - counter.remaining)
}
fn limit() -> CallFailure {
    CallFailure::kernel(
        FailureKind::Protocol,
        "body_limit",
        "模型保存载荷超过每次生成的总预算",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn text_blocks_always_consume_structural_budget(
            text in ".{0,256}",
            reasoning in any::<bool>(),
        ) {
            let bytes = text.len();
            let block = if reasoning {
                ContentBlock::Reasoning(text)
            } else {
                ContentBlock::Text(text)
            };
            let event = ModelEvent::Content(block);
            prop_assert_eq!(measure(&event, bytes + 1).unwrap(), bytes + 1);
            prop_assert!(measure(&event, bytes).is_err());
        }
    }
}

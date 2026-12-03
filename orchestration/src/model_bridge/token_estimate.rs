//! Legacy input adaptation to the model-owned synchronous calculations.
use super::*;
use crate::{Message, ToolSpec};
pub use magumu_model::calculation::text_tokens;

/// Portable snapshot with the legacy base-cost surface.
#[derive(Clone)]
pub struct Input {
    pub(crate) base: usize,
    pub(crate) snapshot: magumu_model::calculation::Snapshot,
}
impl Input {
    pub(crate) fn portable(input: &TokenInput) -> Result<Self> {
        let snapshot = magumu_model::calculation::input(super::dto::counting(
            input.clone(),
        )?)?;
        Ok(Self {
            base: snapshot.base(),
            snapshot,
        })
    }
}
/// Text-only attribution retains image costs in the independent image slot.
pub(crate) fn message_weight(message: &Message) -> usize {
    let mut text = message.clone();
    text.blocks
        .retain(|block| matches!(block, crate::ContentBlock::Text { .. }));
    Input::portable(&TokenInput::Messages(vec![text]))
        .map_or(0, |input| input.base)
}
pub(crate) fn tool_weight(tool: &ToolSpec) -> usize {
    Input::portable(&TokenInput::Tools(vec![tool.clone()]))
        .map_or(0, |input| input.base)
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
            prop_assert!(before.snapshot == after.snapshot);
        }
    }
}

use crate::{ContentBlock, ModelRequest, Result};
pub(crate) use magumu_context::UsageLayout;
pub use magumu_session_api::{
    ContextUsage, ContextUsagePart, ContextUsageSegment,
};

pub(crate) trait ContextUsageExt: Sized {
    fn attribute(
        request: &ModelRequest,
        total: usize,
        capacity: usize,
        output_reserve: usize,
        input_budget: usize,
        layout: UsageLayout,
    ) -> Result<Self>;
}
impl ContextUsageExt for ContextUsage {
    fn attribute(
        request: &ModelRequest,
        total: usize,
        capacity: usize,
        output_reserve: usize,
        input_budget: usize,
        layout: UsageLayout,
    ) -> Result<Self> {
        let neutral = crate::model_bridge::dto::request(request)?;
        let weights = magumu_model::calculation::weights(&neutral)?;
        let images = request
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .filter_map(|block| match block {
                ContentBlock::Image { image } => {
                    Some(crate::attachments::image_token_cost(image))
                }
                ContentBlock::Text { .. } => None,
            })
            .fold(0usize, usize::saturating_add);
        let weights =
            magumu_context::UsageWeights::from_neutral(weights, images);
        <Self as magumu_context::ContextUsageExt>::attribute(
            request,
            total,
            capacity,
            output_reserve,
            input_budget,
            layout,
            &weights,
        )
        .map_err(Into::into)
    }
}

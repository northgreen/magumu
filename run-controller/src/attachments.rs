//! 附件受管客户端复用公共API，运行侧仅组合消息预算。
use crate::{ContentBlock, ImageRef};

pub use magumu_session_api::AttachmentStore;
pub use magumu_session_api::attachments::validate_blocks;
pub use magumu_tools_provider::attachments::{MAX_IMAGE_BYTES, MAX_IMAGES};

#[cfg(test)]
mod tests;

/// 累加消息块的保守预算：图片使用领域成本，文本使用UTF-8字节长度。
/// 总计采用饱和加法，供运行准入使用。
pub fn image_tokens(messages: &[crate::Message]) -> usize {
    messages
        .iter()
        .flat_map(|message| &message.blocks)
        .map(|block| match block {
            ContentBlock::Image { image } => image_token_cost(image),
            ContentBlock::Text { text } => text.len(),
        })
        .fold(0usize, usize::saturating_add)
}

pub(crate) fn image_token_cost(image: &ImageRef) -> usize {
    magumu_tools_provider::attachments::image_token_cost(&image.clone().into())
}

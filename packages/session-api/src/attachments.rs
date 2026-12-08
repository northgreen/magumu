//! 消息图片引用与类型化工具结果。
use serde::{Deserialize, Serialize};
/// 单张图片允许的原始字节上限，与工具领域附件权威保持一致。
pub const MAX_IMAGE_BYTES: usize =
    magumu_tools_provider::attachments::MAX_IMAGE_BYTES;
/// 一组内容块的总数上限，文字与图片共用此配额。
pub const MAX_IMAGES: usize = magumu_tools_provider::attachments::MAX_IMAGES;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// 可持久化的图片引用；原始内容由应用唯一附件存储按摘要管理。
pub struct ImageRef {
    /// 内容摘要，用于定位和核验存储中的图片。
    pub digest: String,
    /// 已识别的图片 MIME 类型。
    pub mime: String,
    /// 图片像素宽度。
    pub width: u32,
    /// 图片像素高度。
    pub height: u32,
    /// 原始图片字节数。
    pub bytes: u64,
    /// 导入时提供的来源描述，随业务引用保留。
    pub source: String,
}
impl From<ImageRef> for magumu_agent::content::ImageRef {
    fn from(image: ImageRef) -> Self {
        Self {
            digest: image.digest,
            mime: image.mime,
            width: image.width,
            height: image.height,
            bytes: image.bytes,
            source: image.source,
        }
    }
}
impl From<magumu_agent::content::ImageRef> for ImageRef {
    fn from(image: magumu_agent::content::ImageRef) -> Self {
        Self {
            digest: image.digest,
            mime: image.mime,
            width: image.width,
            height: image.height,
            bytes: image.bytes,
            source: image.source,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
/// 业务消息及工具结果中的有序内容，图片以存储引用传递。
pub enum ContentBlock {
    /// 可直接进入消息正文的文本块。
    Text {
        /// 原始业务文本。
        text: String,
    },
    /// 由唯一附件存储持有内容的图片块。
    Image {
        /// 已导入图片的元数据和摘要引用。
        image: ImageRef,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
/// 工具的业务 JSON 结果及供下一轮消费的类型化内容。
pub struct ToolOutput {
    /// 保持工具原结果 Schema 的 JSON 值。
    pub value: serde_json::Value,
    /// 随工具回执交付的文本或图片引用。
    pub content: Vec<ContentBlock>,
}
impl From<serde_json::Value> for ToolOutput {
    fn from(value: serde_json::Value) -> Self {
        Self {
            value,
            content: vec![],
        }
    }
}

/// 复用工具领域的内容声明校验。
pub use crate::attachment_client::validate_blocks;

//! 附件数据边界与独立可信导入能力；只读能力由agent定义。
use crate::{ContentBlock, Error, ImageRef, Result, capabilities::Handler};
use composition_compat::{Bytes, component_interface, portable::CallContext};

/// 单张图片允许的编码字节上限，单位为字节（8 MiB）。
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// 单次工具输出允许的内容块总数上限，图片与文字共用此配额。
pub const MAX_IMAGES: usize = 8;

/// 可信导入能力与只读能力分别授权。
pub struct TrustedImport(pub Handler<(Bytes, String), ImageRef>);
#[component_interface(
    namespace = "tools",
    name = "attachment_import",
    version = 1,
    portable
)]
impl TrustedImport {
    /// 按签名解码并在配额内原子发布。
    pub async fn import(
        &self,
        ctx: CallContext,
        bytes: Bytes,
        source: String,
    ) -> composition_compat::Result<Result<ImageRef>> {
        (self.0)(ctx, (bytes, source)).await
    }
}

/// 仅授予掌握全部活跃历史和草稿引用的宿主。
pub struct Collector(pub Handler<(Vec<String>, u64), u64>);
#[component_interface(
    namespace = "tools",
    name = "attachment_collector",
    version = 1,
    portable
)]
impl Collector {
    /// 调用方必须汇总全部引用；启动阶段保持显式关闭。
    pub async fn collect_complete(
        &self,
        ctx: CallContext,
        live_digests: Vec<String>,
        grace_ms: u64,
    ) -> composition_compat::Result<Result<u64>> {
        (self.0)(ctx, (live_digests, grace_ms)).await
    }
}

/// 校验元数据的有界性，二进制核验在只读存储边缘完成。
pub fn validate_image(image: &ImageRef) -> Result<()> {
    if image.bytes == 0 || image.bytes > MAX_IMAGE_BYTES as u64 {
        return Err(invalid("图片大小无效或超限"));
    }
    if image.source.len() > 1024
        || !matches!(
            image.mime.as_str(),
            "image/png" | "image/jpeg" | "image/webp"
        )
        || image.width == 0
        || image.height == 0
        || image.width > 8192
        || image.height > 8192
        || u64::from(image.width) * u64::from(image.height) > 16_777_216
    {
        return Err(invalid("图片描述超限"));
    }
    validate_digest(&image.digest)
}

/// 全部内容块共用原有八项及文字大小上限。
pub fn validate_blocks(blocks: &[ContentBlock]) -> Result<()> {
    if blocks.len() > MAX_IMAGES {
        return Err(invalid("内容块超过8项"));
    }
    for block in blocks {
        match block {
            ContentBlock::Image(image) => validate_image(image)?,
            ContentBlock::Text(text) | ContentBlock::Reasoning(text)
                if text.len() > 1_048_576 =>
            {
                return Err(invalid("内容块文字超过1MiB"));
            }
            _ => {}
        }
    }
    Ok(())
}
pub(crate) fn validate_digest(digest: &str) -> Result<()> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid("附件身份无效"));
    }
    Ok(())
}
pub(crate) fn invalid(message: &str) -> Error {
    Error::InvalidArguments(message.into())
}

/// 每512×512瓦片1024 token，供外围预算统一使用。
pub fn image_token_cost(image: &ImageRef) -> usize {
    (image.width as usize)
        .div_ceil(512)
        .saturating_mul((image.height as usize).div_ceil(512))
        .saturating_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn metadata_distinguishes_size_from_dimensions(
            digest in "[a-f0-9]{64}", source in "[a-z]{1,32}",
            oversized in (MAX_IMAGE_BYTES as u64 + 1)..u64::MAX,
            bytes in 1u64..4096,
        ) {
            let mut image = ImageRef {
                digest, source, mime: "image/png".into(),
                width: 1, height: 1, bytes,
            };
            prop_assert!(validate_image(&image).is_ok());
            for size in [0, oversized] {
                image.bytes = size;
                prop_assert!(matches!(
                    validate_image(&image),
                    Err(Error::InvalidArguments(message))
                        if message.contains("大小")
                ));
            }
            image.bytes = bytes;
            image.width = 0;
            prop_assert!(matches!(
                validate_image(&image),
                Err(Error::InvalidArguments(message))
                    if message.contains("描述")
            ));
        }
    }
}

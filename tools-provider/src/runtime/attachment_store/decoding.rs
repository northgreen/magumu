//! 签名、动画与像素预算在发布前完成真实解码。
use crate::{
    Result,
    attachments::{MAX_IMAGE_BYTES, invalid},
};
use image::{ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

pub(crate) fn is_image(bytes: &[u8]) -> bool {
    image::guess_format(bytes).is_ok()
}
pub(super) fn inspect(bytes: &[u8]) -> Result<(String, u32, u32)> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(invalid("图片超过8MiB"));
    }
    let format =
        image::guess_format(bytes).map_err(|_| invalid("图片签名无效"))?;
    let mime = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        _ => return Err(invalid("只接受静态PNG/JPEG/WebP图片")),
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits.clone());
    let decoder = reader
        .into_decoder()
        .map_err(|_| invalid("图片解码失败或超限"))?;
    let animated = match format {
        ImageFormat::Png => image::codecs::png::PngDecoder::with_limits(
            Cursor::new(bytes),
            limits,
        )
        .and_then(|decoder| decoder.is_apng()),
        ImageFormat::WebP => {
            image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
                .map(|decoder| decoder.has_animation())
        }
        _ => Ok(false),
    }
    .map_err(|_| invalid("图片头无效"))?;
    if animated {
        return Err(invalid("不接受动画图片"));
    }
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > 16_777_216 {
        return Err(invalid("图片像素面积超过16Mi像素"));
    }
    image::DynamicImage::from_decoder(decoder)
        .map_err(|_| invalid("图片解码失败或超限"))?;
    Ok((mime.into(), width, height))
}

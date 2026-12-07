//! 请求局部图片字节由只读受管能力取得，传输层仅持有有界内存。
use crate::projection::{InputMessage, Part, bridge};
use crate::{Error, ImageRef, Result};
use composition_compat::portable::{CallContext, ServiceRef};
use magumu_agent::interfaces::{AttachmentReader, AttachmentReaderClient};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, rc::Rc};
use tokio_util::sync::CancellationToken;

pub(crate) const MAX_IMAGES: usize = 8;
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
#[derive(Clone, Default)]
pub(crate) struct Payloads(Rc<BTreeMap<String, Vec<u8>>>);
impl Payloads {
    pub(crate) async fn prepare(
        context: &CallContext,
        reader: Option<&ServiceRef<AttachmentReader>>,
        messages: &[InputMessage],
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let images: Vec<_> = messages
            .iter()
            .flat_map(|message| &message.blocks)
            .filter_map(|part| match part {
                Part::Image { image } => Some(image),
                _ => None,
            })
            .collect();
        if images.len() > MAX_IMAGES {
            return Err(Error::InvalidArguments("单次请求图片超过8张".into()));
        }
        if images.is_empty() {
            return Ok(Self::default());
        }
        let reader = reader.ok_or_else(|| {
            Error::InvalidArguments("图片输入缺少只读附件能力".into())
        })?;
        let client =
            AttachmentReaderClient::new(reader.object.clone(), context.clone())
                .map_err(bridge)?;
        let mut payloads = BTreeMap::new();
        for image in images {
            validate(image)?;
            // 受管读取必须收尾完成，取消在下一项读取准入前核对。
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let bytes = client
                .read(image.clone())
                .await
                .map_err(bridge)?
                .map_err(|_| {
                    Error::InvalidArguments("只读附件能力拒绝图片".into())
                })?
                .0;
            if bytes.len() as u64 != image.bytes
                || format!("{:x}", Sha256::digest(&bytes)) != image.digest
            {
                return Err(Error::InvalidArguments(
                    "附件摘要或大小失配".into(),
                ));
            }
            payloads.insert(image.digest.clone(), bytes);
        }
        Ok(Self(Rc::new(payloads)))
    }
    pub(crate) fn read(&self, image: &ImageRef) -> Result<&[u8]> {
        self.0.get(&image.digest).map(Vec::as_slice).ok_or_else(|| {
            Error::InvalidArguments("图片字节尚未经受管能力读取".into())
        })
    }
}
fn validate(image: &ImageRef) -> Result<()> {
    if image.bytes == 0
        || image.bytes > MAX_IMAGE_BYTES
        || image.width == 0
        || image.height == 0
        || image.width > 8192
        || image.height > 8192
        || u64::from(image.width) * u64::from(image.height) > 16_777_216
        || image.source.len() > 1024
        || image.digest.len() != 64
        || !image
            .digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || !matches!(
            image.mime.as_str(),
            "image/png" | "image/jpeg" | "image/webp"
        )
    {
        return Err(Error::InvalidArguments("图片内容地址元数据无效".into()));
    }
    Ok(())
}
/// 保守图片预算：每512×512瓦片1024 token，附加文字保留原成本。
pub(crate) fn image_tokens(messages: &[InputMessage]) -> usize {
    messages
        .iter()
        .flat_map(|message| &message.blocks)
        .map(|part| match part {
            Part::Image { image } => (image.width as usize)
                .div_ceil(512)
                .saturating_mul((image.height as usize).div_ceil(512))
                .saturating_mul(1024),
            Part::Text { text } => text.len(),
        })
        .fold(0usize, usize::saturating_add)
}

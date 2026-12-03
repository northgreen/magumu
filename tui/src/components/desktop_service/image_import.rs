//! 只接收调用者自己的编码字节，写入自己的Buffer；绝不提供按引用读私有Store接口。
use super::*;
use magumu_orchestration::{AttachmentStore, ContentBlock, ImageRef};

/// 受管导入与图片正文提交；与Desktop共享owner、候选发布屏障及Buffer版本。
pub struct ImageImport {
    service: DesktopService,
    code: ActivationOwner,
}
impl ImageImport {
    pub(super) fn new(service: DesktopService, code: ActivationOwner) -> Self {
        Self { service, code }
    }
}
#[component_interface(namespace = "ui", name = "image_import", version = 1)]
impl ImageImport {
    /// 将编码图片导入调用者已attach的Buffer并返回新revision和同一ImageRef。
    /// 仅接受PNG/JPEG/WebP；拒绝路径、外来Buffer、退役调用与迟到版本。
    pub async fn present(
        &self,
        caller: GuestContext,
        key: String,
        expected: u64,
        bytes: Vec<u8>,
        source: String,
    ) -> Result<(u64, ImageRef)> {
        if caller.is_cleanup()
            || bytes.len() > magumu_orchestration::attachments::MAX_IMAGE_BYTES
        {
            return Err(foreign("图片导入状态或字节预算无效"));
        }
        let binding = self
            .service
            .registry
            .owned(&key, caller.identity())
            .ok_or_else(|| foreign("图片只能提交到调用者自己的Buffer"))?;
        let authority =
            self.service.authority(&key, &binding, self.code.clone());
        let _lease = authority.pin(&caller).await?;
        let permit = self
            .service
            .image_jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| foreign("图片导入忙，请稍后重试"))?;
        let store = match self.service.state.borrow().image_store.clone() {
            Some(store) => store,
            None => AttachmentStore::user().map_err(foreign)?,
        };
        let image = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.import(&bytes, source)
        })
        .await
        .map_err(foreign)?
        .map_err(foreign)?;
        let _commit = authority.pin(&caller).await?;
        let document = super::super::document::NativeDocument {
            blocks: crate::images::content_blocks(&[ContentBlock::Image {
                image: image.clone(),
            }]),
            lines: vec![],
            items: vec![],
            pages: vec![],
        };
        let buffer = BoundBuffer {
            authority,
            key,
            id: binding.buffer,
            registry: self.service.registry.clone(),
        };
        Ok((buffer.update(expected, document)?, image))
    }
}

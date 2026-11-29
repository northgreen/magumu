//! 仅写入宿主已指定的附件域，不向模块公开路径或回收权。
use crate::{AttachmentStore, ImageRef, Result};
use composition_compat::component_interface;

/// 组合根授予可信 MCP/ACP 边缘的有限附件导入能力。
#[derive(composition_host::Component)]
pub struct Attachments {
    #[input]
    store: AttachmentStore,
}

#[component_interface(
    namespace = "agent",
    name = "module_attachments",
    version = 1,
    portable
)]
impl Attachments {
    /// 在宿主按格式、像素、字节和总配额校验后导入图片。
    pub async fn import(
        &self,
        bytes: Vec<u8>,
        source: String,
    ) -> composition_compat::Result<Result<ImageRef>> {
        let store = self.store.clone();
        Ok(
            tokio::task::spawn_blocking(move || store.import(&bytes, source))
                .await
                .unwrap_or(Err(crate::Error::Interrupted)),
        )
    }
}

/// 在现有 Application 装配固定附件域，无隐式目录创建或 GC。
pub async fn install(
    application: &crate::Application,
    store: AttachmentStore,
) -> composition_compat::Result<()> {
    application
        .install::<Attachments>(AttachmentsInputs { store })
        .await?;
    Ok(())
}

//! 读写宿主已指定的附件域，不向模块公开路径或回收权。
use crate::{AttachmentStore, ImageRef, Result};
use composition_compat::component_interface;

/// 组合根授予可信协议边缘的受管图片读写能力。
///
/// 调用者须经 core 取得此能力；图片引用只是内容身份，不授予任意路径权限。
/// ACP 仅为真实 Run 的显式用户图片调用读取，存储根和生命周期归宿主所有。
#[derive(composition_host::Component)]
pub struct Attachments {
    #[input]
    store: AttachmentStore,
}

#[component_interface(
    namespace = "agent",
    name = "module_attachments",
    version = 2,
    portable
)]
impl Attachments {
    /// 从同一宿主附件域读取已授权引用，返回类型化二进制。
    ///
    /// 保留原存储的常规文件、8MiB、大小、SHA-256、格式和尺寸校验。
    /// 缺失、损坏或伪造引用保留原 `InvalidArguments` 错误；
    /// 文件 IO 错误保留原类型。读取没有路径发现、导入或 GC 副作用。
    pub async fn read(
        &self,
        image: ImageRef,
    ) -> composition_compat::Result<Result<composition_compat::Bytes>> {
        let store = self.store.clone();
        Ok(
            tokio::task::spawn_blocking(move || store.read(&image).map(composition_compat::Bytes))
                .await
                .unwrap_or(Err(crate::Error::Interrupted)),
        )
    }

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

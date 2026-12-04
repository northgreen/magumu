//! Business image records and managed attachment clients.
use crate::{Application, Error, Result};
use composition_compat::ExportObject;
use magumu_agent::{AttachmentReader, AttachmentReaderClient};
use magumu_tools_provider::attachments::{
    Collector, CollectorClient, TrustedImport, TrustedImportClient,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell, collections::BTreeSet, path::PathBuf, rc::Rc, time::Duration,
};

#[cfg(test)]
mod tests;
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

#[derive(Clone)]
/// 唯一附件 owner 的业务客户端，克隆共享同一个 Application 绑定。
/// 实际文件操作经受管导入、读取与回收能力执行。
pub struct AttachmentStore {
    root: PathBuf,
    application: Rc<RefCell<Option<Application>>>,
}
impl std::fmt::Debug for AttachmentStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentStore")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}
impl AttachmentStore {
    /// 创建指定根目录的未绑定客户端，实际能力由应用装配阶段提供。
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            application: Rc::new(RefCell::new(None)),
        }
    }
    /// 返回交给宿主唯一附件 owner 的存储根目录。
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
    /// 绑定宿主应用；重复绑定同一实例有效，跨应用绑定返回 Configuration。
    pub fn attach(&self, application: &Application) -> Result<()> {
        let mut current = self.application.borrow_mut();
        if current
            .as_ref()
            .is_some_and(|current| !current.same_instance(application))
        {
            return Err(Error::Configuration(
                "附件客户端已绑定其他应用".into(),
            ));
        }
        *current = Some(application.clone());
        Ok(())
    }
    /// 按 Windows、macOS 或 XDG 状态目录创建用户附件客户端。
    /// 必需的环境目录缺失时返回 Configuration，装配仍由宿主负责。
    pub fn user() -> Result<Self> {
        if cfg!(windows) {
            let root = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
                Error::Configuration("缺少LOCALAPPDATA".into())
            })?;
            return Ok(Self::new(
                PathBuf::from(root).join("magumu/state/attachments"),
            ));
        }
        if cfg!(target_os = "macos") {
            let home = std::env::var_os("HOME")
                .ok_or_else(|| Error::Configuration("缺少HOME".into()))?;
            return Ok(Self::new(PathBuf::from(home).join(
                "Library/Application Support/magumu/state/attachments",
            )));
        }
        let root = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(".local/state"))
            })
            .ok_or_else(|| {
                Error::Configuration("无法确定附件状态目录".into())
            })?;
        Ok(Self::new(root.join("magumu/attachments")))
    }
    fn application(&self) -> Result<Application> {
        self.application.borrow().clone().ok_or_else(|| {
            Error::Configuration("附件客户端尚未绑定宿主受管能力".into())
        })
    }
    /// 经可信导入能力保存图片并返回引用，返回前等待短作用域关闭。
    pub async fn import(
        &self,
        bytes: &[u8],
        source: String,
    ) -> Result<ImageRef> {
        let app = self.application()?;
        let interface = TrustedImport::contract().interface.key();
        let scope = app
            .scope("attachment.import", vec![interface.clone()])
            .await
            .map_err(bridge)?;
        let result = async {
            let client = TrustedImportClient::new(
                scope.require(&interface).await.map_err(bridge)?,
                scope.context(),
            )
            .map_err(bridge)?;
            client
                .import(composition_compat::Bytes(bytes.to_vec()), source)
                .await
                .map_err(bridge)?
                .map(Into::into)
                .map_err(Into::into)
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
    /// 经内核附件读取合同获取图片字节，读取失败保留业务错误语义。
    pub async fn read(&self, image: &ImageRef) -> Result<Vec<u8>> {
        let app = self.application()?;
        let interface = AttachmentReader::contract().interface.key();
        let scope = app
            .scope("attachment.read", vec![interface.clone()])
            .await
            .map_err(bridge)?;
        let result = async {
            let client = AttachmentReaderClient::new(
                scope.require(&interface).await.map_err(bridge)?,
                scope.context(),
            )
            .map_err(bridge)?;
            client
                .read(image.clone().into())
                .await
                .map_err(bridge)?
                .map(|bytes| bytes.0)
                .map_err(|failure| {
                    Error::InvalidArguments(failure.message.into())
                })
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
    /// 将完整存活摘要集合与宽限期交给唯一 owner 回收，返回删除数量。
    /// 调用方须汇总全部有效引用，避免把仍被持有的附件判为闲置。
    pub async fn collect(
        &self,
        live: &BTreeSet<String>,
        grace: Duration,
    ) -> Result<usize> {
        let app = self.application()?;
        let interface = Collector::contract().interface.key();
        let scope = app
            .scope("attachment.collect", vec![interface.clone()])
            .await
            .map_err(bridge)?;
        let result = async {
            let client = CollectorClient::new(
                scope.require(&interface).await.map_err(bridge)?,
                scope.context(),
            )
            .map_err(bridge)?;
            let removed = client
                .collect_complete(
                    live.iter().cloned().collect(),
                    grace.as_millis().min(u128::from(u64::MAX)) as u64,
                )
                .await
                .map_err(bridge)??;
            usize::try_from(removed)
                .map_err(|_| Error::Protocol("附件回收数量超出宿主范围".into()))
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

/// 将业务内容投影到工具领域，统一校验图片数量和引用元数据约束。
pub fn validate_blocks(blocks: &[ContentBlock]) -> Result<()> {
    let neutral = blocks
        .iter()
        .cloned()
        .map(|block| match block {
            ContentBlock::Text { text } => {
                magumu_agent::content::ContentBlock::Text(text)
            }
            ContentBlock::Image { image } => {
                magumu_agent::content::ContentBlock::Image(image.into())
            }
        })
        .collect::<Vec<_>>();
    magumu_tools_provider::attachments::validate_blocks(&neutral)
        .map_err(Into::into)
}
/// 累加消息块的保守预算：图片使用领域成本，文本使用 UTF-8 字节长度。
/// 总计采用饱和加法，供上下文预算使用。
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

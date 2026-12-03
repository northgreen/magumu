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
pub const MAX_IMAGE_BYTES: usize =
    magumu_tools_provider::attachments::MAX_IMAGE_BYTES;
pub const MAX_IMAGES: usize = magumu_tools_provider::attachments::MAX_IMAGES;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRef {
    pub digest: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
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
pub enum ContentBlock {
    Text { text: String },
    Image { image: ImageRef },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub value: serde_json::Value,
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
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            application: Rc::new(RefCell::new(None)),
        }
    }
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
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

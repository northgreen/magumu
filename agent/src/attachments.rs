//! 内容寻址的有界图片存储；历史只保存引用，HTTP 边缘才编码二进制
use crate::{Error, Result};
#[cfg(test)]
mod tests;
use image::{ImageDecoder, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

/// 单图原始字节上限，不允许用压缩图片绕过解码限额
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// 单个请求至多八张图片
pub const MAX_IMAGES: usize = 8;
/// 持久附件描述，不含路径、base64 或像素数据
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRef {
    /// SHA-256 内容地址，仅接受小写十六进制
    pub digest: String,
    /// 通过文件签名与解码确定的 MIME
    pub mime: String,
    /// 实际解码宽度
    pub width: u32,
    /// 实际解码高度
    pub height: u32,
    /// 原始编码字节数
    pub bytes: u64,
    /// 来源标签，仅作为数据展示，不授予路径读取权限
    pub source: String,
}
/// 模型和工具共享的类型化内容；正文原字段仍保存文本
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentBlock {
    /// 附加文字，不会作为系统指令执行
    Text {
        /// 附加文字正文
        text: String,
    },
    /// 受管持久图片引用
    Image {
        /// 受管图片的持久描述
        image: ImageRef,
    },
}
/// 工具结构化结果与多模态载荷分开跨组件传递
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// 沿用原输出 Schema 的结构化业务值
    pub value: serde_json::Value,
    /// 附加模型内容，不通过 JSON 字符串封包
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
/// 显式存储根；清理只在调用方提供全部活跃历史与草稿引用后执行
#[derive(Clone, Debug)]
pub struct AttachmentStore {
    root: PathBuf,
}
impl AttachmentStore {
    /// 使用宿主指定的状态目录，不在工作区创建附件
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    /// 创建默认状态存储；不读写磁盘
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
    /// 按签名和有界解码接收图片；内容寻址使重复粘贴只保留一个文件
    pub fn import(&self, bytes: &[u8], source: String) -> Result<ImageRef> {
        let (mime, width, height) = inspect(bytes)?;
        if source.len() > 1024 {
            return Err(invalid("图片来源过长"));
        }
        let image = ImageRef {
            digest: format!("{:x}", Sha256::digest(bytes)),
            mime,
            width,
            height,
            bytes: bytes.len() as u64,
            source,
        };
        std::fs::create_dir_all(&self.root)?;
        let _lock = self.lock()?;
        let path = self.path(&image)?;
        if path.exists() {
            self.read(&image)?;
            return Ok(image);
        }
        self.check_capacity(bytes.len() as u64)?;
        // 临时文件与最终地址同目录，成功写完才原子发布
        static NEXT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let nonce = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = self.root.join(format!(
            ".{}-{}-{nonce}",
            image.digest,
            std::process::id()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let result = (|| -> Result<()> {
            use std::io::Write;
            let mut file = options.open(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            std::fs::rename(&temp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result?;
        Ok(image)
    }
    /// 解析引用并核对摘要及描述；缺失或损坏明确失败，绝不静默丢图
    pub fn read(&self, image: &ImageRef) -> Result<Vec<u8>> {
        let path = self.path(image)?;
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|_| invalid("附件缺失，无法恢复图片"))?;
        if !meta.is_file()
            || meta.len() != image.bytes
            || meta.len() > MAX_IMAGE_BYTES as u64
        {
            return Err(invalid("附件大小或文件类型无效"));
        }
        let bytes = std::fs::read(path)?;
        if format!("{:x}", Sha256::digest(&bytes)) != image.digest {
            return Err(invalid("附件摘要不匹配"));
        }
        let (mime, width, height) = inspect(&bytes)?;
        if (mime, width, height)
            != (image.mime.clone(), image.width, image.height)
        {
            return Err(invalid("附件描述与图片不匹配"));
        }
        Ok(bytes)
    }
    /// 跨进程串行发布与回收，防止并发绕过总配额；锁等待至多一秒
    fn lock(&self) -> Result<std::fs::File> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(".lock"))?;
        for _ in 0..100 {
            if file.try_lock().is_ok() {
                return Ok(file);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err(invalid("附件存储忙，锁等待超过一秒"))
    }
    fn check_capacity(&self, incoming: u64) -> Result<()> {
        let mut bytes = incoming;
        for (count, entry) in std::fs::read_dir(&self.root)?.enumerate() {
            if count >= 4096 {
                return Err(invalid("附件存储超过4096项"));
            }
            let meta = entry?.metadata()?;
            bytes = bytes.saturating_add(meta.len());
            if bytes > 256 * 1024 * 1024 {
                return Err(invalid("附件存储超过256MiB，请显式回收孤立附件"));
            }
        }
        Ok(())
    }
    fn path(&self, image: &ImageRef) -> Result<PathBuf> {
        if image.digest.len() != 64
            || !image
                .digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("附件身份无效"));
        }
        Ok(self.root.join(&image.digest))
    }
    /// 仅删除未引用且早于宽限期的内容；调用方必须汇总所有会话和草稿
    ///
    /// 不自动在启动时执行，避免尚未加载的历史附件被回收
    pub fn collect(
        &self,
        live: &std::collections::BTreeSet<String>,
        grace: std::time::Duration,
    ) -> Result<usize> {
        if !self.root.exists() {
            return Ok(0);
        }
        let _lock = self.lock()?;
        let mut removed = 0;
        for entry in std::fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.len() != 64
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || live.contains(&name)
            {
                continue;
            }
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.is_file()
                && meta.modified()?.elapsed().is_ok_and(|age| age >= grace)
            {
                std::fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}
/// 签名识别；随机二进制不被当作图片，动画与不支持格式明确拒绝
pub fn is_image(bytes: &[u8]) -> bool {
    image::guess_format(bytes).is_ok()
}
fn inspect(bytes: &[u8]) -> Result<(String, u32, u32)> {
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
        .and_then(|d| d.is_apng()),
        ImageFormat::WebP => {
            image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
                .map(|d| d.has_animation())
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
/// 提交边缘只核对有界描述；二进制摘要在Adapter读取时再次验证
pub fn validate_blocks(blocks: &[ContentBlock]) -> Result<()> {
    if blocks.len() > MAX_IMAGES {
        return Err(invalid("内容块超过8项"));
    }
    for block in blocks {
        match block {
            ContentBlock::Image { image } => {
                if image.bytes == 0
                    || image.source.len() > 1024
                    || !matches!(
                        image.mime.as_str(),
                        "image/png" | "image/jpeg" | "image/webp"
                    )
                    || image.bytes > MAX_IMAGE_BYTES as u64
                    || image.width == 0
                    || image.height == 0
                    || image.width > 8192
                    || image.height > 8192
                    || u64::from(image.width) * u64::from(image.height)
                        > 16_777_216
                {
                    return Err(invalid("图片描述超限"));
                }
                AttachmentStore::new(PathBuf::new()).path(image)?;
            }
            ContentBlock::Text { text } if text.len() > 1_048_576 => {
                return Err(invalid("内容块文字超过1MiB"));
            }
            _ => {}
        }
    }
    Ok(())
}
/// 保守图片预算：每512×512瓦片1024 token，不能当作零成本元数据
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
/// 图片预算和用量归因共用瓦片成本，避免图片归因为零。
pub(crate) fn image_token_cost(image: &ImageRef) -> usize {
    (image.width as usize)
        .div_ceil(512)
        .saturating_mul((image.height as usize).div_ceil(512))
        .saturating_mul(1024)
}
fn invalid(message: &str) -> Error {
    Error::InvalidArguments(message.into())
}

/// 从已授权路径读取有界文件；路径权限仍由工作区服务负责
pub(crate) async fn read_path(path: &Path) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    let meta = file.metadata().await?;
    if !meta.is_file() {
        return Err(invalid("只接受常规文件"));
    }
    let mut bytes = Vec::new();
    (&mut file).take(32).read_to_end(&mut bytes).await?;
    let image = is_image(&bytes);
    let limit = if image { MAX_IMAGE_BYTES } else { 1_048_576 };
    let too_large = || {
        if image {
            invalid("图片超过8MiB")
        } else {
            Error::Io("file exceeds 1MiB; use a bounded file adapter".into())
        }
    };
    if meta.len() > limit as u64 {
        return Err(too_large());
    }
    (&mut file)
        .take((limit + 1 - bytes.len()) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

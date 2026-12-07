//! 内容寻址存储；唯一实例由app装配，读、导入与回收分别授权。
use crate::attachments::{self, Collector, TrustedImport, invalid};
use crate::{ImageRef, Result};
use composition_compat::Bytes;
use magumu_agent::{AttachmentReader, CallFailure, FailureKind};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::PathBuf, rc::Rc, time::Duration};

pub(super) mod decoding;
#[cfg(test)]
mod tests;

/// 构造只保存根；磁盘操作在受管服务调用内完成。
#[derive(Clone, Debug)]
pub struct AttachmentStore {
    root: PathBuf,
}
impl AttachmentStore {
    /// 保存 app 指定的唯一附件根，创建时仅记录路径。
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    pub(crate) fn root(&self) -> &std::path::Path {
        &self.root
    }
    /// agent/model只持有此能力，无法反向取得导入及回收接口。
    pub fn reader(&self) -> AttachmentReader {
        let store = self.clone();
        AttachmentReader(Rc::new(move |_, image| {
            let store = store.clone();
            Box::pin(async move {
                Ok(store.read(&image).map(Bytes).map_err(|error| {
                    CallFailure::kernel(
                        FailureKind::Contract,
                        "attachment_read",
                        &error.to_string(),
                    )
                }))
            })
        }))
    }
    /// 构造独立可信导入能力，校验图片并按 SHA-256 内容身份原子发布。
    /// 受管调用等待阻塞导入任务结束，沿用此存储根与统一文件锁。
    pub fn importer(&self) -> TrustedImport {
        let store = self.clone();
        TrustedImport(Rc::new(move |_, (bytes, source)| {
            let store = store.clone();
            Box::pin(async move {
                // 仅存储根与拥有型字节跨线程；受管调用等待真实导入完成。
                Ok(tokio::task::spawn_blocking(move || {
                    store.import(&bytes.0, source)
                })
                .await
                .unwrap_or_else(|error| {
                    Err(crate::Error::Io(format!("图片导入任务失败：{error}")))
                }))
            })
        }))
    }
    /// 构造供宿主显式授予的孤立附件回收能力。
    /// 调用方汇总全部活跃摘要并给出毫秒宽限期，返回实际删除的附件数。
    pub fn collector(&self) -> Collector {
        let store = self.clone();
        Collector(Rc::new(move |_, (live, grace)| {
            let store = store.clone();
            Box::pin(async move {
                Ok(store.collect(
                    &live.into_iter().collect(),
                    Duration::from_millis(grace),
                ))
            })
        }))
    }
    pub(super) fn import(
        &self,
        bytes: &[u8],
        source: String,
    ) -> Result<ImageRef> {
        let (mime, width, height) = decoding::inspect(bytes)?;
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
        self.publish(&image, bytes)?;
        Ok(image)
    }
    fn publish(&self, image: &ImageRef, bytes: &[u8]) -> Result<()> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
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
            let mut file = options.open(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            // 同目录写完后才发布；所有导入与回收共用文件锁。
            std::fs::rename(&temp, self.path(image)?)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result
    }
    pub(super) fn read(&self, image: &ImageRef) -> Result<Vec<u8>> {
        attachments::validate_image(image)?;
        let path = self.path(image)?;
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|_| invalid("附件缺失，无法恢复图片"))?;
        if !meta.is_file()
            || meta.len() != image.bytes
            || meta.len() > attachments::MAX_IMAGE_BYTES as u64
        {
            return Err(invalid("附件大小或文件类型无效"));
        }
        // 有界读取同时覆盖元数据检查后文件增长的情况。
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(attachments::MAX_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != image.bytes
            || format!("{:x}", Sha256::digest(&bytes)) != image.digest
        {
            return Err(invalid("附件摘要不匹配"));
        }
        let (mime, width, height) = decoding::inspect(&bytes)?;
        if (mime, width, height)
            != (image.mime.clone(), image.width, image.height)
        {
            return Err(invalid("附件描述与图片不匹配"));
        }
        Ok(bytes)
    }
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
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(invalid("附件存储忙，锁等待超过一秒"))
    }
    fn check_capacity(&self, incoming: u64) -> Result<()> {
        let mut bytes = incoming;
        for (count, entry) in std::fs::read_dir(&self.root)?.enumerate() {
            if count >= 4096 {
                return Err(invalid("附件存储超过4096项"));
            }
            bytes = bytes.saturating_add(entry?.metadata()?.len());
            if bytes > 256 * 1024 * 1024 {
                return Err(invalid("附件存储超过256MiB，请显式回收孤立附件"));
            }
        }
        Ok(())
    }
    fn path(&self, image: &ImageRef) -> Result<PathBuf> {
        attachments::validate_digest(&image.digest)?;
        Ok(self.root.join(&image.digest))
    }
    fn collect(&self, live: &BTreeSet<String>, grace: Duration) -> Result<u64> {
        if !self.root.exists() {
            return Ok(0);
        }
        let _lock = self.lock()?;
        let mut removed = 0;
        for entry in std::fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if attachments::validate_digest(&name).is_err()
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

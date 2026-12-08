//! 原子持久批准；跨进程锁内重读合并，逐调用核对批准代次
//!
//! 严格版本/重复键检查复用 Config 解析器，不记录密钥或清单正文
//! version2 文件是批准权威，锁文件串行写者，临时文件失败后回收
use super::*;
use std::{
    fs::File,
    io::{Read, Write},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// 规范清单路径下的主体批准身份；代次用于逐调用撤权检查
pub(super) struct Approval {
    /// 清单声明的主体名称
    pub name: String,
    /// 本次批准代次，不随同名主体重新批准复用
    pub generation: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// 严格version2持久信任文档；不接受开发旧版或未知字段
pub(super) struct SavedTrust {
    /// 必须为2
    pub version: u32,
    /// 全库单调写入代次
    pub generation: u64,
    /// 规范清单路径到明确批准的映射
    pub full_product: BTreeMap<PathBuf, Approval>,
}
impl Default for SavedTrust {
    fn default() -> Self {
        Self {
            version: 2,
            generation: 0,
            full_product: BTreeMap::new(),
        }
    }
}

/// 有界读取严格库，缺失视为空批准；格式/代次错误不能回退为默认信任
pub(super) fn read(path: &Path) -> Result<SavedTrust> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SavedTrust::default());
        }
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(Error::Configuration("信任库必须为常规文件".into()));
    }
    let mut source = String::new();
    file.take(Config::SOURCE_LIMIT as u64 + 1)
        .read_to_string(&mut source)?;
    if source.len() > Config::SOURCE_LIMIT {
        return Err(Error::Configuration("信任库超过2MiB".into()));
    }
    let document = Config::parse_document(&source)?;
    if document.get("version").and_then(serde_json::Value::as_u64) != Some(2) {
        return Err(Error::Configuration(
            "信任库只接受version2，请重新明确批准组件".into(),
        ));
    }
    let saved: SavedTrust =
        serde_json::from_value(document).map_err(|error| {
            Error::Configuration(format!("无效信任库：{error}"))
        })?;
    if saved.full_product.values().any(|approval| {
        approval.generation == 0 || approval.generation > saved.generation
    }) {
        return Err(Error::Configuration("信任库批准代次无效".into()));
    }
    Ok(saved)
}

/// 进程间锁内重读、应用更新并原子替换；I/O失败不报告成功
pub(super) fn edit<F>(path: &Path, update: F) -> Result<SavedTrust>
where
    F: FnOnce(&mut SavedTrust) -> Result<()>,
{
    if let Some(parent) = path.parent() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(path.with_extension("lock"))?;
    // 等待持锁写者完成后重读，避免并发批准丢失或撤权复活
    lock.lock()?;
    let mut saved = read(path)?;
    update(&mut saved)?;
    saved.generation = saved.generation.checked_add(1).ok_or_else(|| {
        Error::Configuration(
            "项目信任版本已达上限，请清理旧工作区信任记录后重试".into(),
        )
    })?;
    save(path, &saved)?;
    Ok(saved)
}

fn save(path: &Path, saved: &SavedTrust) -> Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary =
        path.with_extension(format!("{}-{serial}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = (|| -> Result<()> {
        file.write_all(&serde_json::to_vec_pretty(saved)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

/// 签发逐调用读盘核对的批准租约，读取失败等同撤权，不使用mtime缓存
pub(super) fn persistent_grant(
    file: PathBuf,
    subject: PathBuf,
    name: String,
    generation: u64,
) -> Result<CapabilityGrant> {
    // 不依赖mtime缓存：每次调用读取原子文件，包含同大小同时间替换
    CapabilityGrant::checked(move || {
        let saved = read(&file)
            .map_err(|_| composition_compat::Error::CapabilityRevoked)?;
        if saved.full_product.get(&subject).is_some_and(|approval| {
            approval.name == name && approval.generation == generation
        }) {
            Ok(())
        } else {
            Err(composition_compat::Error::CapabilityRevoked)
        }
    })
    .map_err(bridge)
}

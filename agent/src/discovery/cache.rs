//! 独立候选缓存，完整成功后原子替换；读取不会联网或发布模型。
use super::Candidates;
use crate::{Error, ProviderConfig, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_CACHE_BYTES: u64 = 24 * 1024 * 1024;
/// 可审计的候选快照。旧数据仍可查看，但必须配置完整预算后才能创建模型。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// 磁盘缓存格式版本。
    pub version: u32,
    /// Provider 本地名称，不包含凭据。
    pub provider: String,
    /// Adapter、显式发现地址与凭据引用的摘要，不落盘敏感 URL。
    pub source: String,
    /// 最近完整成功的 Unix 毫秒时间。
    pub fetched_ms: u64,
    /// 从磁盘加载一律标为旧快照；仅成功显式刷新得到 false。
    #[serde(skip)]
    pub stale: bool,
    /// 待配置候选，不能转为运行模型的预算声明。
    pub candidates: Candidates,
}
/// 缓存隔离键；连接策略改变后不会把另一 endpoint 的旧候选冒充当前来源。
pub fn source(provider: &ProviderConfig) -> String {
    let mut digest = Sha256::new();
    digest.update(provider.adapter_version.to_le_bytes());
    for field in [
        provider.name.as_str(),
        provider.adapter.as_str(),
        provider.endpoint.as_str(),
        provider
            .discovery
            .as_ref()
            .map(|s| s.endpoint.as_str())
            .unwrap_or(""),
        provider.api_key_env.as_deref().unwrap_or(""),
    ] {
        digest.update((field.len() as u64).to_le_bytes());
        digest.update(field.as_bytes());
    }
    // 只摘要用户配置的来源声明；实际获取值始终留在进程缓存。
    let declaration = serde_json::to_vec(&provider.api_key)
        .expect("credential source declaration serializes");
    digest.update(declaration);
    format!("{:x}", digest.finalize())
}
/// 返回来源隔离文件路径；Provider 名不参与路径拼接。
pub fn path(directory: &Path, provider: &ProviderConfig) -> PathBuf {
    directory.join(format!("{}.json", source(provider)))
}
/// 只读启动缓存；不存在为 None，坏缓存明确失败，不请求网络。
pub fn load(
    directory: &Path,
    provider: &ProviderConfig,
) -> Result<Option<Snapshot>> {
    let file = match fs::File::open(path(directory, provider)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_CACHE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CACHE_BYTES {
        return Err(Error::Protocol("发现缓存超过限额".into()));
    }
    let mut snapshot: Snapshot = serde_json::from_slice(&bytes)
        .map_err(|_| Error::Protocol("发现缓存无效".into()))?;
    if snapshot.version != 1
        || snapshot.source != source(provider)
        || snapshot.provider != provider.name
    {
        return Err(Error::Protocol("发现缓存来源不匹配".into()));
    }
    snapshot.candidates.validate(
        provider
            .discovery
            .as_ref()
            .ok_or_else(|| Error::Configuration("未启用模型发现".into()))?,
    )?;
    snapshot.stale = true;
    Ok(Some(snapshot))
}
struct Pending(PathBuf);
impl Drop for Pending {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
/// 成功遍历后落盘。写入/同步/替换失败不删除旧文件，临时产物由 guard 清理。
pub fn store(
    directory: &Path,
    provider: &ProviderConfig,
    candidates: Candidates,
) -> Result<Snapshot> {
    candidates.validate(
        provider
            .discovery
            .as_ref()
            .ok_or_else(|| Error::Configuration("未启用模型发现".into()))?,
    )?;
    fs::create_dir_all(directory)?;
    let snapshot = Snapshot {
        version: 1,
        provider: provider.name.clone(),
        source: source(provider),
        fetched_ms: crate::now_ms(),
        stale: false,
        candidates,
    };
    let bytes = serde_json::to_vec(&snapshot)
        .map_err(|_| Error::Protocol("发现缓存编码失败".into()))?;
    if bytes.len() as u64 > MAX_CACHE_BYTES {
        return Err(Error::Protocol("发现缓存超过限额".into()));
    }
    let destination = path(directory, provider);
    let temporary = directory.join(format!(
        ".{}.{}.{}.tmp",
        snapshot.source,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let pending = Pending(temporary);
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&pending.0, destination)?;
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    Ok(snapshot)
}
/// 唯一联网/落盘组合入口；失败保持旧快照和全部活跃模型。
pub async fn refresh(
    application: &crate::Application,
    directory: &Path,
    provider: &ProviderConfig,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Snapshot> {
    let candidates =
        super::refresh(application, provider, cancel.clone()).await?;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    store(directory, provider, candidates)
}

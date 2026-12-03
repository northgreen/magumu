//! 旧候选快照门面；缓存隔离、校验和原子写盘归模型领域。
use super::Candidates;
use crate::{Error, ProviderConfig, Result};
use magumu_model::discovery::cache as neutral;
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub version: u32,
    pub provider: String,
    pub source: String,
    pub fetched_ms: u64,
    #[serde(skip)]
    pub stale: bool,
    pub candidates: Candidates,
}
fn old(value: neutral::Snapshot) -> Snapshot {
    Snapshot {
        version: value.version,
        provider: value.provider,
        source: value.source,
        fetched_ms: value.fetched_ms,
        stale: value.stale,
        candidates: value.candidates.into(),
    }
}
pub fn source(provider: &ProviderConfig) -> String {
    neutral::source(&provider.clone().into())
}
pub fn path(directory: &Path, provider: &ProviderConfig) -> PathBuf {
    neutral::path(directory, &provider.clone().into())
}
pub fn load(
    directory: &Path,
    provider: &ProviderConfig,
) -> Result<Option<Snapshot>> {
    neutral::load(directory, &provider.clone().into())
        .map(|value| value.map(old))
        .map_err(Into::into)
}
pub fn store(
    directory: &Path,
    provider: &ProviderConfig,
    candidates: Candidates,
) -> Result<Snapshot> {
    neutral::store(directory, &provider.clone().into(), candidates.into())
        .map(old)
        .map_err(Into::into)
}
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

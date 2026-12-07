//! 旧候选快照门面；缓存隔离、校验和原子写盘归模型领域。
use super::Candidates;
use crate::{Error, ProviderConfig, Result};
use magumu_model::discovery::cache as neutral;
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
/// 完整发现遍历的候选快照，来源身份和陈旧状态随快照显式保留。
pub struct Snapshot {
    /// 磁盘缓存格式版本，当前模型权威接受版本 1。
    pub version: u32,
    /// Provider 的本地名称，用于加载时核对归属。
    pub provider: String,
    /// Provider、Adapter 版本、连接和发现地址及静态凭据来源声明的摘要。
    pub source: String,
    /// 最近完整成功保存的 Unix 毫秒时间。
    pub fetched_ms: u64,
    /// 从磁盘加载时为 true，完整刷新并保存成功时为 false；此值跳过序列化。
    #[serde(skip)]
    pub stale: bool,
    /// 仅包含待配置 ID 的候选，模型预算仍须由用户显式配置。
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
/// 计算包含 Adapter 版本与完整静态凭据声明的缓存身份，隔离来源变更。
/// 实际获取的环境值和命令输出留在进程凭据缓存。
pub fn source(provider: &ProviderConfig) -> String {
    neutral::source(&provider.clone().into())
}
/// 用来源摘要生成缓存文件路径，Provider 名称作为摘要输入而非路径片段。
pub fn path(directory: &Path, provider: &ProviderConfig) -> PathBuf {
    neutral::path(directory, &provider.clone().into())
}
/// 仅读取本地缓存，校验版本、来源身份及候选限额后标为 stale。
/// 文件缺席返回 None，损坏或来源失配返回错误。
pub fn load(
    directory: &Path,
    provider: &ProviderConfig,
) -> Result<Option<Snapshot>> {
    neutral::load(directory, &provider.clone().into())
        .map(|value| value.map(old))
        .map_err(Into::into)
}
/// 校验完整候选后写临时文件、同步并原子替换，成功返回新鲜快照。
/// 写入失败保留旧缓存，临时文件由模型领域的清理守卫回收。
pub fn store(
    directory: &Path,
    provider: &ProviderConfig,
    candidates: Candidates,
) -> Result<Snapshot> {
    neutral::store(directory, &provider.clone().into(), candidates.into())
        .map(old)
        .map_err(Into::into)
}
/// 显式执行受管发现遍历，成功且取消检查通过后替换缓存。
/// 发现调用沿当前应用解析 Adapter 能力与代次；缓存来源摘要只标识
/// 静态来源声明，运行期调用授权与提供者存活校验仍由 core 负责。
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

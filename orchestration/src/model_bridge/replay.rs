//! 供应商续写状态独立于正文，且只允许原连接域消费
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 有界供应商续写信封；Debug 隐去加密内容及摘要
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelReplay {
    /// Adapter、Provider、endpoint、远端模型共同生成的域
    pub domain: String,
    /// 供应商有序输出项，只在原 Adapter 边缘解码
    pub items: Vec<serde_json::Value>,
    /// 可供展示的推理摘要，始终与最终正文分离
    pub summary: Vec<String>,
}
impl std::fmt::Debug for ModelReplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelReplay")
            .field("domain", &self.domain)
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}
impl ModelReplay {
    /// 单轮状态至多 512KiB/128 项，拒绝损坏或跨域恢复
    pub fn validate(&self, domain: &str) -> Result<()> {
        if self.domain != domain {
            return Err(Error::Protocol("模型续写状态属于其他连接域".into()));
        }
        if self.items.len() > 128
            || serde_json::to_vec(self)?.len() > 524_288
            || self.items.iter().any(|item| {
                !matches!(
                    item["type"].as_str(),
                    Some("reasoning" | "message" | "function_call")
                )
            })
        {
            return Err(Error::Protocol("模型续写状态超限或类型无效".into()));
        }
        Ok(())
    }
}
/// 内容无关的连接域；地址和凭据均不写入续写信封
pub(crate) fn replay_domain(
    adapter: &str,
    provider: &str,
    endpoint: &str,
    model: &str,
) -> String {
    let mut hash = Sha256::new();
    for part in [adapter, provider, endpoint, model] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

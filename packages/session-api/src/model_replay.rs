//! 供应商续写的会话数据视图。
use serde::{Deserialize, Serialize};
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
impl ModelReplay {
    /// 单轮状态至多512KiB和128项，校验连接域及有序输出项类型。
    pub fn validate(&self, domain: &str) -> crate::Result<()> {
        if self.domain != domain {
            return Err(crate::Error::Protocol(
                "模型续写状态属于其他连接域".into(),
            ));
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
            return Err(crate::Error::Protocol(
                "模型续写状态超限或类型无效".into(),
            ));
        }
        Ok(())
    }
}
impl std::fmt::Debug for ModelReplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelReplay")
            .field("domain", &self.domain)
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

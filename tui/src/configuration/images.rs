//! 图片显示配置；业务原图限制继续由AttachmentStore执行。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 终端图片协议选择；auto保守识别，未知终端使用原文字描述。
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageProtocol {
    /// 只识别Kitty原生终端；SSH/tmux等未知链路回退。
    #[default]
    Auto,
    /// 显式选择Kitty unicode-placeholder协议。
    Kitty,
    /// 仅显示附件描述，完全关闭图形输出。
    Disabled,
}

/// 终端拥有的显示预算；严格JSON，修改后重启生效。
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ImageSettings {
    /// 协议选择，默认auto；Sixel/iTerm2尚未完成遮罩与清理验收。
    pub protocol: ImageProtocol,
    /// 协议缓存保守预算，范围1..64MiB，默认16MiB。
    #[schemars(range(min = 1048576, max = 67108864))]
    pub cache_bytes: usize,
    /// 单个缩略图像素上限，范围4096..1048576，默认262144。
    #[schemars(range(min = 4096, max = 1048576))]
    pub preview_pixels: u32,
    /// auto能力查询等待上限，1..150毫秒，默认40；显式协议和disabled跳过查询。
    #[schemars(range(min = 1, max = 150))]
    pub probe_timeout_ms: u16,
}
impl Default for ImageSettings {
    fn default() -> Self {
        Self {
            protocol: ImageProtocol::Auto,
            cache_bytes: 16 * 1024 * 1024,
            preview_pixels: 262144,
            probe_timeout_ms: 40,
        }
    }
}
impl ImageSettings {
    /// 与Schema相同的预算约束，供直接宿主装配验证。
    pub fn validate(&self) -> magumu_orchestration::Result<()> {
        if !(1048576..=67108864).contains(&self.cache_bytes)
            || !(4096..=1048576).contains(&self.preview_pixels)
            || !(1..=150).contains(&self.probe_timeout_ms)
        {
            return Err(magumu_orchestration::Error::Configuration(
                "图片显示预算超出允许范围".into(),
            ));
        }
        Ok(())
    }
}

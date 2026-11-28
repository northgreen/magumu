//! 滚动偏好由键位文件承载，Schema与运行时使用同一声明。
use serde::{Deserialize, Serialize};

/// 滚轮和翻页动画；单行按键及定位始终即时。
#[derive(
    Clone,
    Copy,
    Debug,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.scroll.settings", version = 1)]
#[serde(default, deny_unknown_fields)]
#[schemars(example = ScrollSettings::default())]
pub struct ScrollSettings {
    /// 启用平滑滚动，默认true；false立即提交合法目标。
    #[schemars(default = "enabled")]
    pub enabled: bool,
    /// 低运动偏好，默认false；true优先关闭滚轮和翻页动画。
    #[schemars(default)]
    pub reduced_motion: bool,
}
fn enabled() -> bool {
    true
}
impl Default for ScrollSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            reduced_motion: false,
        }
    }
}

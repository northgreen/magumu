//! Strict hint settings owned by the same Keymap definition.
use serde::{Deserialize, Serialize};

/// Presentation only; matching and bindings remain unchanged when disabled.
#[derive(
    Clone,
    Copy,
    Debug,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.keymap.which_key", version = 1)]
#[serde(default, deny_unknown_fields)]
pub struct WhichKeySettings {
    /// 是否显示右下角提示；关闭后停止提示定时器。
    pub enabled: bool,
    /// 合法前缀或Hydra出现后的等待毫秒数；0立即显示。
    #[schemars(range(max = 60000))]
    pub delay_ms: u64,
    /// 面板最大列数，含边框；实际宽度限制在终端内。
    #[schemars(range(min = 16, max = 240))]
    pub width: u16,
    /// 面板最大行数，含标题、边框和页脚。
    #[schemars(range(min = 5, max = 80))]
    pub height: u16,
}
impl Default for WhichKeySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            delay_ms: 400,
            width: 48,
            height: 12,
        }
    }
}
impl WhichKeySettings {
    pub(super) fn validate(self) -> magumu_orchestration::Result<()> {
        if self.delay_ms > 60_000
            || !(16..=240).contains(&self.width)
            || !(5..=80).contains(&self.height)
        {
            return Err(magumu_orchestration::Error::Configuration(
                "which_key: delay_ms须为0–60000，width为16–240，height为5–80"
                    .into(),
            ));
        }
        Ok(())
    }
}

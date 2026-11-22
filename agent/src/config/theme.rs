//! 应用主题配置的严格磁盘边界；实际颜色解析、链接和降色由TUI唯一权威完成。
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 配置与实际内置提供者共享名称集合，不维护第二张选择列表。
pub const BUILTIN_THEMES: &[&str] = &["mocha", "latte", "frappe", "macchiato", "legacy"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    pub theme: String,
    pub overrides: ThemeOverrides,
    pub color_mode: ThemeColorMode,
}
impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            theme: "provider".into(),
            overrides: ThemeOverrides::default(),
            color_mode: ThemeColorMode::Auto,
        }
    }
}
impl ThemeConfig {
    pub(super) fn validate(&self) -> crate::Result<()> {
        if self.theme != "provider" && !BUILTIN_THEMES.contains(&self.theme.as_str()) {
            return Err(crate::Error::Configuration("未知主题名称".into()));
        }
        if self.overrides.palette.len() > 256 || self.overrides.groups.len() > 4096 {
            return Err(crate::Error::Configuration("主题覆盖数量超限".into()));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeOverrides {
    pub palette: BTreeMap<String, String>,
    pub groups: BTreeMap<String, ThemeAssignment>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ThemeAssignment {
    Link {
        group: String,
    },
    Style {
        #[serde(default)]
        foreground: Option<String>,
        #[serde(default)]
        background: Option<String>,
        #[serde(default)]
        add: Vec<ThemeEffect>,
        #[serde(default)]
        remove: Vec<ThemeEffect>,
    },
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeEffect {
    Bold,
    Dim,
    Italic,
    Underline,
    Reverse,
    Strike,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub enum ThemeColorMode {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "truecolor")]
    Truecolor,
    #[serde(rename = "256")]
    Ansi256,
    #[serde(rename = "16")]
    Ansi16,
    #[serde(rename = "mono")]
    Mono,
}

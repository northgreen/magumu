//! 应用主题配置的严格磁盘边界；实际颜色解析、链接和降色由TUI唯一权威完成。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_PALETTE: usize = 256;
const MAX_GROUPS: usize = 4096;

/// 配置与实际内置提供者共享名称集合，不维护第二张选择列表。
pub const BUILTIN_THEMES: &[&str] = &["mocha", "latte", "frappe", "macchiato", "legacy"];

/// 严格主题选择及覆盖输入；颜色解析和降色由 TUI 服务完成
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    /// provider 或内置主题名
    #[schemars(schema_with = "theme_schema")]
    pub theme: String,
    /// 色板和命名样式覆盖
    pub overrides: ThemeOverrides,
    /// 终端颜色能力策略
    pub color_mode: ThemeColorMode,
}
fn theme_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names = std::iter::once("provider")
        .chain(BUILTIN_THEMES.iter().copied())
        .collect::<Vec<_>>();
    schemars::json_schema!({ "type": "string", "enum": names })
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
        if self.overrides.palette.len() > MAX_PALETTE || self.overrides.groups.len() > MAX_GROUPS {
            return Err(crate::Error::Configuration("主题覆盖数量超限".into()));
        }
        Ok(())
    }
}
/// 用户覆盖声明，不在 agent 配置层解析颜色表达式
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeOverrides {
    /// 命名颜色到颜色表达式
    #[schemars(extend("maxProperties" = MAX_PALETTE))]
    pub palette: BTreeMap<String, String>,
    /// 命名样式到链接或局部样式
    #[schemars(extend("maxProperties" = MAX_GROUPS))]
    pub groups: BTreeMap<String, ThemeAssignment>,
}
/// 单组样式赋值，显式区分链接和样式覆盖
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(transform = super::schema::describe_kind)]
pub enum ThemeAssignment {
    /// 引用另一命名组
    Link {
        /// 被引用的组名，环由主题实现拒绝
        group: String,
    },
    /// 部分覆盖样式属性
    Style {
        /// 可选前景颜色表达式
        #[serde(default)]
        foreground: Option<String>,
        /// 可选背景颜色表达式
        #[serde(default)]
        background: Option<String>,
        /// 添加的文字效果
        #[serde(default)]
        add: Vec<ThemeEffect>,
        /// 移除的文字效果
        #[serde(default)]
        remove: Vec<ThemeEffect>,
    },
}
/// 跨终端样式效果，不在配置层写 ANSI 控制序列
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThemeEffect {
    /// 粗体
    Bold,
    /// 弱化
    Dim,
    /// 斜体
    Italic,
    /// 下划线
    Underline,
    /// 前背景交换
    Reverse,
    /// 删除线
    Strike,
}
/// 宿主渲染端的颜色能力选择
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub enum ThemeColorMode {
    /// 根据终端能力自动选择
    #[default]
    #[serde(rename = "auto")]
    Auto,
    /// 使用真彩色
    #[serde(rename = "truecolor")]
    Truecolor,
    /// 使用 256 色
    #[serde(rename = "256")]
    Ansi256,
    /// 使用 16 色
    #[serde(rename = "16")]
    Ansi16,
    /// 不输出颜色
    #[serde(rename = "mono")]
    Mono,
}

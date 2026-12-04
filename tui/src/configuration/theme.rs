//! 应用主题配置的严格磁盘边界；名称可用性由运行时注册表校验
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_PALETTE: usize = 256;
const MAX_GROUPS: usize = 4096;

/// 严格主题选择及覆盖输入；颜色解析和降色由 TUI 服务完成
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    /// 已注册的主题名称；运行时校验实际可用性
    #[schemars(
        length(min = 1, max = 128),
        regex(pattern = "^[A-Za-z0-9_.-]+$")
    )]
    pub theme: String,
    /// 色板和命名样式覆盖
    pub overrides: ThemeOverrides,
    /// 终端颜色能力策略
    pub color_mode: ThemeColorMode,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            theme: "frappe".into(),
            overrides: ThemeOverrides::default(),
            color_mode: ThemeColorMode::Auto,
        }
    }
}
impl ThemeConfig {
    /// 校验主题名为 1..=128 字节的 ASCII 字母、数字或 `_.-`，
    /// 并限制覆盖为至多 256 个色板项和 4096 个样式组。
    /// 名称可用性与颜色表达式由运行时主题服务校验，格式失败返回 Configuration。
    pub fn validate(&self) -> magumu_orchestration::Result<()> {
        if self.theme.is_empty()
            || self.theme.len() > 128
            || !self.theme.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)
            })
        {
            return Err(magumu_orchestration::Error::Configuration(
                "主题名称格式非法".into(),
            ));
        }
        if self.overrides.palette.len() > MAX_PALETTE
            || self.overrides.groups.len() > MAX_GROUPS
        {
            return Err(magumu_orchestration::Error::Configuration(
                "主题覆盖数量超限".into(),
            ));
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
#[schemars(transform = describe_kind)]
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

fn describe_kind(schema: &mut schemars::Schema) {
    let Some(branches) = schema.get_mut("oneOf").and_then(|v| v.as_array_mut())
    else {
        return;
    };
    for branch in branches {
        let Some(description) = branch.get("description").cloned() else {
            continue;
        };
        if let Some(kind) = branch
            .get_mut("properties")
            .and_then(|v| v.get_mut("kind"))
            .and_then(|v| v.as_object_mut())
        {
            kind.insert("description".into(), description);
        }
    }
}

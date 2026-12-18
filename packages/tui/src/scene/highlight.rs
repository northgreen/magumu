//! 视觉语义与视觉实现分离：组件声明只有名称/用途；调色板、颜色和组链接只属于主题
use super::{invalid, valid_name};
mod capability;
pub use capability::{ColorMode, TerminalColors};
use magumu_session_api::Result;
use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
    sync::Arc,
};
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.highlight.declaration", version = 2)]
#[serde(deny_unknown_fields)]
/// 组件声明的视觉用途；不允许声明颜色或默认链接
pub struct Declaration {
    /// 有限语义组名
    pub name: String,
    /// 用途描述，最多1024字节且无控制字符
    pub purpose: String,
}
impl Declaration {
    /// 校验名称和用途边界；非法输入返回InvalidOutput
    pub fn validate(&self) -> Result<()> {
        if !valid_name(&self.name)
            || self.purpose.len() > 1024
            || self.purpose.chars().any(char::is_control)
        {
            return Err(invalid("高亮组声明无效"));
        }
        Ok(())
    }
}
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.theme.effect", version = 2)]
#[serde(rename_all = "snake_case")]
/// 主题可添加或移除的文字效果
pub enum Effect {
    /// 粗体
    Bold,
    /// 暗化
    Dim,
    /// 斜体
    Italic,
    /// 下划线
    Underline,
    /// 前景背景反转
    Reverse,
    /// 删除线
    Strike,
}
impl Effect {
    fn modifier(self) -> Modifier {
        match self {
            Self::Bold => Modifier::BOLD,
            Self::Dim => Modifier::DIM,
            Self::Italic => Modifier::ITALIC,
            Self::Underline => Modifier::UNDERLINED,
            Self::Reverse => Modifier::REVERSED,
            Self::Strike => Modifier::CROSSED_OUT,
        }
    }
}
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.theme.assignment", version = 2)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
/// 一个主题组的完整赋值；覆盖时整体替换，不逐字段合并
pub enum Assignment {
    /// 复用另一个主题组，编译时检测缺失目标和循环
    Link {
        /// 被链接组名
        group: String,
    },
    /// 具体颜色与效果，仅由主题持有
    Style {
        /// 前景颜色或调色板名称；None继承基础样式
        #[serde(default)]
        foreground: Option<String>,
        /// 背景颜色或调色板名称；None继承基础样式
        #[serde(default)]
        background: Option<String>,
        /// 要添加的文字效果
        #[serde(default)]
        add: Vec<Effect>,
        /// 要移除的文字效果，不得与add重叠
        #[serde(default)]
        remove: Vec<Effect>,
    },
}
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.theme.definition", version = 2)]
#[serde(deny_unknown_fields)]
/// 严格主题输入；反序列化拒绝重复键，编译后才可原子发布
pub struct Theme {
    /// 最多256个命名颜色
    #[serde(default, deserialize_with = "unique_map")]
    pub palette: BTreeMap<String, String>,
    /// 最多4096个语义组赋值
    #[serde(default, deserialize_with = "unique_map")]
    pub groups: BTreeMap<String, Assignment>,
}
/// 已解析样式只依赖主题版本；不会修改节点内容版本或几何缓存
#[derive(Clone, Debug, Default)]
pub struct ResolvedTheme {
    /// 主题权威分配的版本，不参与内容/布局缓存键
    pub revision: u64,
    styles: Arc<BTreeMap<String, Style>>,
    focused: Option<bool>,
}
impl ResolvedTheme {
    /// 窗口视觉状态后于provider/overrides；共享样式表，不复制内容或几何
    pub fn with_focus(&self, focused: bool) -> Self {
        Self {
            focused: Some(focused),
            ..self.clone()
        }
    }
    /// 降色只变换解析后的样式，绝不进入树、Markdown或布局缓存键
    pub fn with_color_mode(
        mut self,
        mode: ColorMode,
        terminal: &TerminalColors,
    ) -> Self {
        let mode = terminal.resolve(mode);
        for (group, style) in Arc::make_mut(&mut self.styles) {
            *style = capability::quantize(*style, mode);
            if mode == ColorMode::Mono {
                if group.contains("selected") || group == "buffer_tab.active" {
                    *style = style.add_modifier(Modifier::REVERSED);
                } else if group.starts_with("diagnostic.")
                    || group.ends_with(".focused")
                    || group.ends_with(".error")
                {
                    *style = style
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                }
            }
        }
        self
    }
    /// 判断组是否有编译后赋值，不要求该组由当前内容声明
    pub fn assigned(&self, group: &str) -> bool {
        self.styles.contains_key(group)
    }
    /// 查询实际样式；未知组为空，ui.selected另叠加当前窗口焦点样式
    pub fn style(&self, group: &str) -> Style {
        if group == "ui.selected"
            && let Some(focused) = self.focused
        {
            let name = if focused {
                "ui.selected.focused"
            } else {
                "ui.selected.unfocused"
            };
            if let Some(style) = self.styles.get(name) {
                return self
                    .styles
                    .get(group)
                    .copied()
                    .unwrap_or_default()
                    .patch(*style);
            }
        }
        self.styles.get(group).copied().unwrap_or_default()
    }
    /// 返回声明中未赋值的去重组名，按名称排序
    pub fn unassigned<'a>(
        &self,
        declarations: impl IntoIterator<Item = &'a Declaration>,
    ) -> Vec<String> {
        declarations
            .into_iter()
            .filter(|group| !self.styles.contains_key(&group.name))
            .map(|group| group.name.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}
impl Theme {
    /// 原始字符串预算与编译后的颜色数据分开，类型化调用仍保留载荷限制
    pub(crate) fn payload_size(&self) -> usize {
        let palette = self
            .palette
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum::<usize>();
        palette
            + self
                .groups
                .iter()
                .map(|(key, assignment)| {
                    key.len()
                        + match assignment {
                            Assignment::Link { group } => group.len(),
                            Assignment::Style {
                                foreground,
                                background,
                                add,
                                remove,
                            } => {
                                foreground.as_ref().map_or(0, String::len)
                                    + background.as_ref().map_or(0, String::len)
                                    + (add.len() + remove.len()) * 8
                            }
                        }
                })
                .sum::<usize>()
    }
    /// 先解析所有颜色和链接，任何错误都不能替换现有主题
    pub fn compile(&self, revision: u64) -> Result<ResolvedTheme> {
        if self.palette.len() > 256 || self.groups.len() > 4096 {
            return Err(invalid("主题调色板或高亮组超限"));
        }
        let palette = self
            .palette
            .iter()
            .map(|(name, value)| {
                if !valid_name(name) {
                    return Err(invalid("调色板名称无效"));
                }
                Ok((name.clone(), color(value)?))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut styles = BTreeMap::new();
        for name in self.groups.keys() {
            if !valid_name(name) {
                return Err(invalid("主题高亮组名称无效"));
            }
            let mut current = name.as_str();
            let mut visited = BTreeSet::new();
            let mut path = vec![];
            let style = loop {
                if let Some(style) = styles.get(current) {
                    break *style;
                }
                if !visited.insert(current) || visited.len() > 64 {
                    return Err(invalid("高亮组链接循环或超过64层"));
                }
                path.push(current);
                match self.groups.get(current).ok_or_else(|| {
                    invalid(format!("高亮组链接目标不存在：{current}"))
                })? {
                    Assignment::Link { group } => {
                        if !valid_name(group) {
                            return Err(invalid("高亮组链接名称无效"));
                        }
                        current = group;
                    }
                    Assignment::Style {
                        foreground,
                        background,
                        add,
                        remove,
                    } => {
                        let resolve = |value: &str| {
                            palette
                                .get(value)
                                .copied()
                                .map(Ok)
                                .unwrap_or_else(|| color(value))
                        };
                        let mut style = Style::default();
                        if let Some(value) = foreground {
                            style = style.fg(resolve(value)?);
                        }
                        if let Some(value) = background {
                            style = style.bg(resolve(value)?);
                        }
                        let add =
                            add.iter().fold(Modifier::empty(), |all, e| {
                                all | e.modifier()
                            });
                        let remove =
                            remove.iter().fold(Modifier::empty(), |all, e| {
                                all | e.modifier()
                            });
                        if add.intersects(remove) {
                            return Err(invalid("主题文字效果同时添加与移除"));
                        }
                        break style.add_modifier(add).remove_modifier(remove);
                    }
                }
            };
            for entry in path {
                styles.insert(entry.to_string(), style);
            }
        }
        Ok(ResolvedTheme {
            revision,
            styles: Arc::new(styles),
            focused: None,
        })
    }
}
fn color(value: &str) -> Result<Color> {
    Color::from_str(value)
        .map_err(|_| invalid(format!("无效主题颜色：{value}")))
}

/// 配置中的重复键必须报错，不能由Map静默保留最后一项
fn unique_map<'de, D, V>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct Unique<V>(std::marker::PhantomData<V>);
    impl<'de, V: Deserialize<'de>> serde::de::Visitor<'de> for Unique<V> {
        type Value = BTreeMap<String, V>;
        fn expecting(
            &self,
            f: &mut std::fmt::Formatter<'_>,
        ) -> std::fmt::Result {
            f.write_str("无重复键的主题对象")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut output = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, V>()? {
                if output.insert(key.clone(), value).is_some() {
                    return Err(serde::de::Error::custom(format!(
                        "重复主题键：{key}"
                    )));
                }
            }
            Ok(output)
        }
    }
    deserializer.deserialize_map(Unique(std::marker::PhantomData))
}

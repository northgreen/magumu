//! 视觉语义与视觉实现分离：组件声明只有名称/用途；调色板、颜色和组链接只属于主题
use super::{invalid, valid_name};
use next_agent::Result;
use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.highlight.declaration", version = 2)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub name: String,
    pub purpose: String,
}
impl Declaration {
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
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.theme.effect", version = 2)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Bold,
    Dim,
    Italic,
    Underline,
    Reverse,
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
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.theme.assignment", version = 2)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Assignment {
    Link {
        group: String,
    },
    Style {
        #[serde(default)]
        foreground: Option<String>,
        #[serde(default)]
        background: Option<String>,
        #[serde(default)]
        add: Vec<Effect>,
        #[serde(default)]
        remove: Vec<Effect>,
    },
}
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.theme.definition", version = 2)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    #[serde(default)]
    pub palette: BTreeMap<String, String>,
    #[serde(default)]
    pub groups: BTreeMap<String, Assignment>,
}
/// 已解析样式只依赖主题版本；不会修改节点内容版本或几何缓存
#[derive(Clone, Debug, Default)]
pub struct ResolvedTheme {
    pub revision: u64,
    styles: BTreeMap<String, Style>,
}
impl ResolvedTheme {
    pub fn assigned(&self, group: &str) -> bool {
        self.styles.contains_key(group)
    }
    pub fn style(&self, group: &str) -> Style {
        self.styles.get(group).copied().unwrap_or_default()
    }
    pub fn unassigned<'a>(
        &self,
        declarations: impl IntoIterator<Item = &'a Declaration>,
    ) -> Vec<String> {
        declarations
            .into_iter()
            .filter(|group| !self.styles.contains_key(&group.name))
            .map(|group| group.name.clone())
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
                match self
                    .groups
                    .get(current)
                    .ok_or_else(|| invalid(format!("高亮组链接目标不存在：{current}")))?
                {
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
                        let add = add
                            .iter()
                            .fold(Modifier::empty(), |all, e| all | e.modifier());
                        let remove = remove
                            .iter()
                            .fold(Modifier::empty(), |all, e| all | e.modifier());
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
        Ok(ResolvedTheme { revision, styles })
    }
}
fn color(value: &str) -> Result<Color> {
    Color::from_str(value).map_err(|_| invalid(format!("无效主题颜色：{value}")))
}

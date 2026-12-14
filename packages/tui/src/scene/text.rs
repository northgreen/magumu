//! 上层内容的语义文本；解析缓存只持组引用，实际样式由绘制时的独立主题提供
use super::highlight::ResolvedTheme;
use ratatui::{layout::Alignment, style::Modifier};
use std::{borrow::Cow, fmt, sync::Arc};
mod selection;
pub(crate) use selection::prefix_hash;
pub use selection::{RawSource, SourceMap};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
/// 有序语义组引用，颜色仅在resolve时从主题取得
pub struct Style {
    /// 按先后顺序叠加的组名；不可变共享以复用解析结果
    pub groups: Arc<Vec<String>>,
}
impl Style {
    #[cfg(test)]
    /// 以默认主题解析测试期样式，不用于生产排版
    pub fn test_style(&self) -> ratatui::style::Style {
        self.resolve(
            &crate::components::theme_provider::default_theme()
                .compile(0)
                .unwrap(),
        )
    }
    /// 建立单组引用，不在此校验组是否已声明
    pub fn group(name: impl Into<String>) -> Self {
        Self {
            groups: Arc::new(vec![name.into()]),
        }
    }
    /// 将other置于更高优先级；重复组移动到末尾，共享相同Arc时不复制
    pub fn patch(mut self, other: Self) -> Self {
        if self.groups.is_empty() {
            return other;
        }
        if other.groups.is_empty() || Arc::ptr_eq(&self.groups, &other.groups) {
            return self;
        }
        for group in other.groups.iter() {
            let groups = Arc::make_mut(&mut self.groups);
            if let Some(index) =
                groups.iter().position(|existing| existing == group)
            {
                groups.remove(index);
            }
            groups.push(group.clone());
        }
        self
    }
    /// 将支持的终端文字效果转为text.*语义组，不存储具体颜色
    pub fn add_modifier(self, modifiers: Modifier) -> Self {
        let mut result = self;
        for (flag, name) in [
            (Modifier::BOLD, "text.bold"),
            (Modifier::DIM, "text.dim"),
            (Modifier::ITALIC, "text.italic"),
            (Modifier::UNDERLINED, "text.underline"),
            (Modifier::REVERSED, "text.reverse"),
            (Modifier::CROSSED_OUT, "text.strike"),
        ] {
            if modifiers.contains(flag) {
                result = result.patch(Self::group(name));
            }
        }
        result
    }
    /// 按组顺序从当前主题合并单元格样式；缺失组贡献空样式
    pub fn resolve(&self, theme: &ResolvedTheme) -> ratatui::style::Style {
        self.groups
            .iter()
            .fold(ratatui::style::Style::default(), |style, group| {
                style.patch(theme.style(group))
            })
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
/// 可借用或拥有原文的语义片段；本类型不做控制字符清理
pub struct Span<'a> {
    /// 原始文本，不含布局补空格
    pub content: Cow<'a, str>,
    /// 片段级语义组
    pub style: Style,
}
impl<'a> Span<'a> {
    /// 建立没有附加样式的片段
    pub fn raw(text: impl Into<Cow<'a, str>>) -> Self {
        Self {
            content: text.into(),
            style: Style::default(),
        }
    }
    /// 建立保留原文所有权形式的语义片段
    pub fn styled(text: impl Into<Cow<'a, str>>, style: Style) -> Self {
        Self {
            content: text.into(),
            style,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
/// 一条逻辑源行；折行由场景布局完成，不修改spans
pub struct Line<'a> {
    /// 按源码顺序排列的片段
    pub spans: Vec<Span<'a>>,
    /// 行基础语义样式
    pub style: Style,
    /// 可选水平对齐，None沿用上层策略
    pub alignment: Option<Alignment>,
    /// 宽度不足时的处理，默认按词折行
    pub overflow: super::Overflow,
    /// 原文可复制范围；None为整行，空范围表示纯装饰。
    pub copy_range: Option<std::ops::Range<usize>>,
    /// 块布局的源投影；None为未经块适配的原行。
    pub source_map: Option<SourceMap>,
    /// 显式源码复制时使用的共享原Markdown范围。
    pub raw_source: Option<RawSource>,
    /// 宿主会话排版用的稳定来源坐标。
    pub(crate) history: Option<crate::history_pages::HistoryLine>,
}
impl Default for Line<'_> {
    fn default() -> Self {
        Self {
            spans: vec![],
            style: Style::default(),
            alignment: None,
            overflow: super::Overflow::WordWrap,
            copy_range: None,
            source_map: None,
            raw_source: None,
            history: None,
        }
    }
}
impl<'a> Line<'a> {
    /// 建立单个无样式片段的逻辑行
    pub fn raw(text: impl Into<Cow<'a, str>>) -> Self {
        Self::from(vec![Span::raw(text)])
    }
    /// 建立具有行基础样式的逻辑行
    pub fn styled(text: impl Into<Cow<'a, str>>, style: Style) -> Self {
        Self::raw(text).style(style)
    }
    /// 替换行基础样式，保留片段样式
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
    /// 设置行对齐，返回更新后的拥有型逻辑行
    pub fn alignment(mut self, alignment: Alignment) -> Self {
        self.alignment = Some(alignment);
        self
    }
    /// 累加各片段的终端显示宽度；不是跨片段字素排版后的屏幕行数
    pub fn width(&self) -> usize {
        use unicode_width::UnicodeWidthStr;
        self.spans.iter().map(|span| span.content.width()).sum()
    }
    /// 仅供边框等终端装饰及旧输入适配；正文几何不依赖此转换
    pub fn resolve(
        &self,
        theme: &ResolvedTheme,
    ) -> ratatui::text::Line<'static> {
        let spans = self
            .spans
            .iter()
            .map(|span| {
                ratatui::text::Span::styled(
                    span.content.clone().into_owned(),
                    span.style.resolve(theme),
                )
            })
            .collect::<Vec<_>>();
        let mut line =
            ratatui::text::Line::from(spans).style(self.style.resolve(theme));
        line.alignment = self.alignment;
        line
    }
}
impl<'a> From<Vec<Span<'a>>> for Line<'a> {
    fn from(spans: Vec<Span<'a>>) -> Self {
        Self {
            spans,
            ..Self::default()
        }
    }
}
impl<'a> From<&'a str> for Line<'a> {
    fn from(text: &'a str) -> Self {
        Self::raw(text)
    }
}
impl From<String> for Line<'static> {
    fn from(text: String) -> Self {
        Self::raw(text)
    }
}
impl fmt::Display for Line<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for span in &self.spans {
            f.write_str(&span.content)?;
        }
        Ok(())
    }
}

//! 上层内容的语义文本；解析缓存只持组引用，实际样式由绘制时的独立主题提供
use super::highlight::ResolvedTheme;
use ratatui::{layout::Alignment, style::Modifier};
use std::{borrow::Cow, fmt, sync::Arc};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub groups: Arc<Vec<String>>,
}
impl Style {
    #[cfg(test)]
    pub fn test_style(&self) -> ratatui::style::Style {
        self.resolve(
            &crate::components::theme_provider::default_theme()
                .compile(0)
                .unwrap(),
        )
    }
    pub fn group(name: impl Into<String>) -> Self {
        Self {
            groups: Arc::new(vec![name.into()]),
        }
    }
    pub fn patch(mut self, other: Self) -> Self {
        if self.groups.is_empty() {
            return other;
        }
        if other.groups.is_empty() || Arc::ptr_eq(&self.groups, &other.groups) {
            return self;
        }
        for group in other.groups.iter() {
            let groups = Arc::make_mut(&mut self.groups);
            if let Some(index) = groups.iter().position(|existing| existing == group) {
                groups.remove(index);
            }
            groups.push(group.clone());
        }
        self
    }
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
    pub fn resolve(&self, theme: &ResolvedTheme) -> ratatui::style::Style {
        self.groups
            .iter()
            .fold(ratatui::style::Style::default(), |style, group| {
                style.patch(theme.style(group))
            })
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span<'a> {
    pub content: Cow<'a, str>,
    pub style: Style,
}
impl<'a> Span<'a> {
    pub fn raw(text: impl Into<Cow<'a, str>>) -> Self {
        Self {
            content: text.into(),
            style: Style::default(),
        }
    }
    pub fn styled(text: impl Into<Cow<'a, str>>, style: Style) -> Self {
        Self {
            content: text.into(),
            style,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line<'a> {
    pub spans: Vec<Span<'a>>,
    pub style: Style,
    pub alignment: Option<Alignment>,
    pub overflow: super::Overflow,
}
impl Default for Line<'_> {
    fn default() -> Self {
        Self {
            spans: vec![],
            style: Style::default(),
            alignment: None,
            overflow: super::Overflow::WordWrap,
        }
    }
}
impl<'a> Line<'a> {
    pub fn raw(text: impl Into<Cow<'a, str>>) -> Self {
        Self::from(vec![Span::raw(text)])
    }
    pub fn styled(text: impl Into<Cow<'a, str>>, style: Style) -> Self {
        Self::raw(text).style(style)
    }
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
    pub fn alignment(mut self, alignment: Alignment) -> Self {
        self.alignment = Some(alignment);
        self
    }
    pub fn width(&self) -> usize {
        use unicode_width::UnicodeWidthStr;
        self.spans.iter().map(|span| span.content.width()).sum()
    }
    /// 仅供边框等终端装饰及旧输入适配；正文几何不依赖此转换
    pub fn resolve(&self, theme: &ResolvedTheme) -> ratatui::text::Line<'static> {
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
        let mut line = ratatui::text::Line::from(spans).style(self.style.resolve(theme));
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

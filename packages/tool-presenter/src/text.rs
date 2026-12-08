//! 展示器内部的语义行构造，不引用绘制框架
use crate::document::{DocumentLine, DocumentSpan, DocumentStyle};
use std::{borrow::Cow, fmt};

#[derive(Clone, Default)]
pub(crate) struct Style {
    pub groups: Vec<String>,
}
impl Style {
    pub fn group(name: impl Into<String>) -> Self {
        Self {
            groups: vec![name.into()],
        }
    }
}
#[derive(Clone)]
pub(crate) struct Span<'a> {
    pub content: Cow<'a, str>,
    pub style: Style,
}
impl<'a> Span<'a> {
    pub fn styled(text: impl Into<Cow<'a, str>>, style: Style) -> Self {
        Self {
            content: text.into(),
            style,
        }
    }
}
#[derive(Clone, Default)]
pub(crate) struct Line<'a> {
    pub spans: Vec<Span<'a>>,
    pub style: Style,
}
impl<'a> Line<'a> {
    pub fn raw(text: impl Into<Cow<'a, str>>) -> Self {
        Self::styled(text, Style::default())
    }
    pub fn styled(text: impl Into<Cow<'a, str>>, style: Style) -> Self {
        Self {
            spans: vec![Span::styled(text, Style::default())],
            style,
        }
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
impl From<Line<'_>> for DocumentLine {
    fn from(line: Line<'_>) -> Self {
        fn style(style: Style) -> DocumentStyle {
            DocumentStyle {
                groups: style.groups,
                ..Default::default()
            }
        }
        Self {
            spans: line
                .spans
                .into_iter()
                .map(|span| DocumentSpan {
                    text: span.content.into_owned(),
                    style: style(span.style),
                })
                .collect(),
            style: style(line.style),
            alignment: None,
        }
    }
}
impl From<DocumentLine> for Line<'static> {
    fn from(line: DocumentLine) -> Self {
        Self {
            style: Style {
                groups: line.style.groups,
            },
            spans: line
                .spans
                .into_iter()
                .map(|span| Span {
                    content: span.text.into(),
                    style: Style {
                        groups: span.style.groups,
                    },
                })
                .collect(),
        }
    }
}

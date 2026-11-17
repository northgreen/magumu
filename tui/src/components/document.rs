//! 语言无关的内容数据：拥有的文本、样式、列表和分页，不传Frame/Widget引用
use next_agent::{Error, Result};
use ratatui::{
    layout::Alignment,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::ListItem,
};
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Document {
    pub lines: Vec<DocumentLine>,
    pub items: Vec<DocumentItem>,
    pub pages: Vec<Vec<DocumentLine>>,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentStyle {
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub add: u16,
    pub remove: u16,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentSpan {
    pub text: String,
    pub style: DocumentStyle,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentLine {
    pub spans: Vec<DocumentSpan>,
    pub style: DocumentStyle,
    pub alignment: Option<String>,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentItem {
    pub text: String,
    pub style: DocumentStyle,
}
pub(crate) struct NativeDocument {
    pub lines: Vec<Line<'static>>,
    pub items: Vec<ListItem<'static>>,
    pub pages: Vec<Vec<Line<'static>>>,
}
impl DocumentStyle {
    pub(crate) fn capture(style: Style) -> Self {
        Self {
            foreground: style.fg.map(|color| color.to_string()),
            background: style.bg.map(|color| color.to_string()),
            add: style.add_modifier.bits(),
            remove: style.sub_modifier.bits(),
        }
    }
    fn native(self) -> Result<Style> {
        let mut style = Style::default();
        if let Some(color) = self.foreground {
            style = style.fg(color
                .parse::<Color>()
                .map_err(|_| Error::InvalidOutput("无效前景色".into()))?);
        }
        if let Some(color) = self.background {
            style = style.bg(color
                .parse::<Color>()
                .map_err(|_| Error::InvalidOutput("无效背景色".into()))?);
        }
        let add = Modifier::from_bits(self.add)
            .ok_or_else(|| Error::InvalidOutput("无效文字样式位".into()))?;
        let remove = Modifier::from_bits(self.remove)
            .ok_or_else(|| Error::InvalidOutput("无效移除样式位".into()))?;
        Ok(style.add_modifier(add).remove_modifier(remove))
    }
}
impl DocumentLine {
    pub(crate) fn capture(line: Line<'static>) -> Self {
        Self {
            spans: line
                .spans
                .into_iter()
                .map(|span| DocumentSpan {
                    text: span.content.into_owned(),
                    style: DocumentStyle::capture(span.style),
                })
                .collect(),
            style: DocumentStyle::capture(line.style),
            alignment: line.alignment.map(|alignment| {
                match alignment {
                    Alignment::Left => "left",
                    Alignment::Center => "center",
                    Alignment::Right => "right",
                }
                .into()
            }),
        }
    }
    fn native(self) -> Result<Line<'static>> {
        let spans = self
            .spans
            .into_iter()
            .map(|span| {
                Ok(Span::styled(
                    crate::render::safe(&span.text),
                    span.style.native()?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut line = Line::from(spans).style(self.style.native()?);
        line.alignment = match self.alignment.as_deref() {
            None => None,
            Some("left") => Some(Alignment::Left),
            Some("center") => Some(Alignment::Center),
            Some("right") => Some(Alignment::Right),
            _ => return Err(Error::InvalidOutput("无效行对齐".into())),
        };
        Ok(line)
    }
}
impl Document {
    pub fn text(text: &str) -> Self {
        Self {
            lines: text
                .lines()
                .map(|text| DocumentLine {
                    spans: vec![DocumentSpan {
                        text: text.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }
    pub(crate) fn native(self) -> Result<NativeDocument> {
        if self.lines.len() > 65_536
            || self.items.len() > 4096
            || self.pages.len() > 256
            || self.pages.iter().any(|page| page.len() > 65_536)
        {
            return Err(Error::InvalidOutput(
                "内容超过行数/列表/分页上限，请分页读取".into(),
            ));
        }
        let lines = self
            .lines
            .into_iter()
            .map(DocumentLine::native)
            .collect::<Result<_>>()?;
        let items = self
            .items
            .into_iter()
            .map(|item| {
                Ok(ListItem::new(crate::render::safe(&item.text)).style(item.style.native()?))
            })
            .collect::<Result<_>>()?;
        let pages = self
            .pages
            .into_iter()
            .map(|page| page.into_iter().map(DocumentLine::native).collect())
            .collect::<Result<_>>()?;
        Ok(NativeDocument {
            lines,
            items,
            pages,
        })
    }
    pub(crate) fn capture(projection: crate::render::content::Projection) -> Self {
        Self {
            lines: projection
                .lines
                .into_iter()
                .map(DocumentLine::capture)
                .collect(),
            items: projection
                .items
                .into_iter()
                .map(|item| DocumentItem {
                    text: item.text,
                    style: DocumentStyle::capture(item.style),
                })
                .collect(),
            pages: projection
                .pages
                .into_iter()
                .map(|page| page.into_iter().map(DocumentLine::capture).collect())
                .collect(),
        }
    }
}

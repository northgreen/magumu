//! 语言无关的内容数据：拥有的文本、样式、列表和分页，不传Frame/Widget引用
mod blocks;
mod history;
mod sizing;
use crate::scene::text::{Line, Span, Style};
pub use blocks::DocumentBlock;
pub use blocks::ToolRef;
pub(crate) use blocks::{NativeBlock, NativeTable};
use next_agent::{Error, Result};
use ratatui::{layout::Alignment, style::Modifier};
#[derive(
    Clone, Debug, Default, serde::Serialize, serde::Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.document", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 严格拥有型内容协议；blocks与lines/items/pages互斥，总载荷最多8MiB
pub struct Document {
    /// 文本、卡片和表格块；最多4096块、8层、65536源行
    pub blocks: Vec<DocumentBlock>,
    /// 无块模式的逻辑正文行
    pub lines: Vec<DocumentLine>,
    /// 可选列表条目，最多4096项
    pub items: Vec<DocumentItem>,
    /// 可选分页，最多256页；每页最多65536源行
    pub pages: Vec<Vec<DocumentLine>>,
}
#[derive(
    Clone, Debug, Default, serde::Serialize, serde::Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.document.style", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 语义样式输入；内容不能携带具体颜色，实际样式由独立主题解析
pub struct DocumentStyle {
    /// 按顺序组合的语义高亮组，最多16个
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// 保留字段，任何Some值均拒绝，不接受命名色绕过主题
    pub foreground: Option<String>,
    /// 保留字段，必须为None
    pub background: Option<String>,
    /// 支持的文字效果位，转换为text.*语义组
    pub add: u16,
    /// 必须为零；移除效果由主题赋值控制
    pub remove: u16,
}
#[derive(
    Clone, Debug, Default, serde::Serialize, serde::Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.document.span", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 一段原文及其语义样式；转换时清理终端控制字符
pub struct DocumentSpan {
    /// 原始UTF-8文本
    pub text: String,
    /// 片段样式，覆盖行基础样式
    pub style: DocumentStyle,
}
#[derive(
    Clone, Debug, Default, serde::Serialize, serde::Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.document.line", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 逻辑源行，不包含窗口宽度或折行后坐标
pub struct DocumentLine {
    /// 按原文顺序排列的片段
    pub spans: Vec<DocumentSpan>,
    /// 整行基础样式
    pub style: DocumentStyle,
    /// None或left/center/right，其他值拒绝
    pub alignment: Option<String>,
}
#[derive(
    Clone, Debug, Default, serde::Serialize, serde::Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.document.item", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 列表中的只读显示条目，不携带可执行回调
pub struct DocumentItem {
    /// 条目原文
    pub text: String,
    /// 条目语义样式
    pub style: DocumentStyle,
}
pub(crate) struct NativeDocument {
    pub blocks: Vec<NativeBlock>,
    pub lines: Vec<Line<'static>>,
    pub items: Vec<crate::render::content::ContentItem>,
    pub pages: Vec<Vec<Line<'static>>>,
}
impl NativeDocument {
    pub(crate) fn capture(mut projection: crate::render::content::Projection) -> Result<Self> {
        if !projection.blocks.is_empty()
            && (!projection.lines.is_empty()
                || !projection.items.is_empty()
                || !projection.pages.is_empty())
        {
            return Err(Error::InvalidOutput(
                "blocks不能与lines/items/pages同时使用".into(),
            ));
        }
        if projection
            .blocks
            .iter()
            .map(NativeBlock::count)
            .sum::<usize>()
            > 4096
            || projection
                .blocks
                .iter()
                .map(|block| block.source_lines().count())
                .sum::<usize>()
                > 65_536
            || projection
                .blocks
                .iter()
                .any(|block| !block.valid_shape() || block.depth() > 8)
            || projection.lines.len() > 65_536
            || projection.items.len() > 4096
            || projection.pages.len() > 256
            || projection.pages.iter().any(|page| page.len() > 65_536)
        {
            return Err(Error::InvalidOutput(
                "内容超过行数/列表/分页上限，请分页读取".into(),
            ));
        }
        fn style(s: Style) -> usize {
            128 + s
                .groups
                .iter()
                .map(|group| group.len() * 6 + 8)
                .sum::<usize>()
        }
        fn line(l: &Line<'_>) -> usize {
            96 + style(l.style.clone())
                + l.spans
                    .iter()
                    .map(|s| 64 + style(s.style.clone()) + s.content.len().saturating_mul(6))
                    .sum::<usize>()
        }
        let bound = 64
            + projection
                .blocks
                .iter()
                .map(|block| 512 * block.count() + block.source_lines().map(line).sum::<usize>())
                .sum::<usize>()
            + projection.lines.iter().map(line).sum::<usize>()
            + projection
                .pages
                .iter()
                .map(|page| 32 + page.iter().map(line).sum::<usize>())
                .sum::<usize>()
            + projection
                .items
                .iter()
                .map(|i| 64 + style(i.style.clone()) + i.text.len().saturating_mul(6))
                .sum::<usize>();
        if bound > 8_388_608 && sizing::projection_size(&projection) > 8_388_608 {
            return Err(Error::InvalidOutput("内容超过8MiB".into()));
        }
        // 原生枚举已保证样式/对齐有效，但正文仍使用和跨语言Document相同的终端字符清理
        for line in projection
            .lines
            .iter_mut()
            .chain(projection.pages.iter_mut().flatten())
        {
            for span in &mut line.spans {
                if span
                    .content
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
                {
                    span.content = crate::render::safe(&span.content).into();
                }
            }
        }
        for block in &mut projection.blocks {
            block.sanitize();
        }
        Ok(Self {
            blocks: projection.blocks,
            lines: projection.lines,
            pages: projection.pages,
            items: projection
                .items
                .into_iter()
                .map(|i| {
                    crate::render::content::ContentItem::new(crate::render::safe(&i.text))
                        .style(i.style)
                })
                .collect(),
        })
    }
}
impl DocumentStyle {
    pub(crate) fn capture(style: Style) -> Self {
        Self {
            groups: style.groups.as_ref().clone(),
            ..Self::default()
        }
    }
    fn native(self) -> Result<Style> {
        if self.groups.len() > 16 {
            return Err(Error::InvalidOutput(
                "Document样式最多组合16个高亮组".into(),
            ));
        }
        let mut style = Style::default();
        for group in self.groups {
            if !crate::scene::valid_name(&group) {
                return Err(Error::InvalidOutput("无效高亮组名".into()));
            }
            style = style.patch(Style::group(group));
        }
        if self.foreground.is_some() || self.background.is_some() {
            return Err(Error::InvalidOutput(
                "内容组件不能指定颜色；请声明groups并由独立主题赋值".into(),
            ));
        }
        let add = Modifier::from_bits(self.add)
            .ok_or_else(|| Error::InvalidOutput("无效文字样式位".into()))?;
        let remove = Modifier::from_bits(self.remove)
            .ok_or_else(|| Error::InvalidOutput("无效移除样式位".into()))?;
        if !remove.is_empty() {
            return Err(Error::InvalidOutput(
                "Document语义样式不接受remove；请通过独立主题定义组".into(),
            ));
        }
        Ok(style.add_modifier(add))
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
    /// 工具卡片中的列表/分页是只读展示；在计算池转成块，绘制时不再解析颜色或JSON
    pub(crate) fn tool_blocks(self) -> Result<Vec<NativeBlock>> {
        let native = self.native()?;
        if native.blocks.iter().any(|block| block.depth() >= 8) {
            return Err(Error::InvalidOutput(
                "工具展示最多7层块，宿主卡片另占1层".into(),
            ));
        }
        if !native.blocks.is_empty() {
            return Ok(native.blocks);
        }
        let mut lines = native.lines;
        for item in native.items {
            lines.push(Line::styled(item.text, item.style));
        }
        for (index, page) in native.pages.into_iter().enumerate() {
            lines.push(Line::styled(format!("页 {}", index + 1), Style::default()));
            lines.extend(page);
        }
        Ok(vec![NativeBlock {
            lines: lines.into(),
            card: None,
            ..Default::default()
        }])
    }
    /// 上界内直接传递本地结果；接近载荷上限时才计算精确JSON大小，保持外部协议限制一致
    pub(crate) fn check_payload(&self) -> Result<()> {
        blocks::validate(self)?;
        if !self.blocks.is_empty() {
            if sizing::document_size(self) > 8_388_608 {
                return Err(Error::InvalidOutput("内容超过8MiB".into()));
            }
            return Ok(());
        }
        fn style(s: &DocumentStyle) -> usize {
            96 + s
                .groups
                .iter()
                .map(|group| group.len().saturating_mul(6) + 8)
                .sum::<usize>()
                + s.foreground
                    .as_ref()
                    .map_or(0, |s| s.len().saturating_mul(6))
                + s.background
                    .as_ref()
                    .map_or(0, |s| s.len().saturating_mul(6))
        }
        fn line(l: &DocumentLine) -> usize {
            96 + style(&l.style)
                + l.spans
                    .iter()
                    .map(|s| 64 + style(&s.style) + s.text.len().saturating_mul(6))
                    .sum::<usize>()
        }
        let bound = 64
            + self.lines.iter().map(line).sum::<usize>()
            + self
                .pages
                .iter()
                .map(|page| 32 + page.iter().map(line).sum::<usize>())
                .sum::<usize>()
            + self
                .items
                .iter()
                .map(|i| 64 + style(&i.style) + i.text.len().saturating_mul(6))
                .sum::<usize>();
        if bound > 8_388_608 && sizing::document_size(self) > 8_388_608 {
            return Err(Error::InvalidOutput("内容投影超过8MiB".into()));
        }
        Ok(())
    }
    /// 按str::lines构造无样式正文，不在此执行预算校验或控制字符清理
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
        self.check_payload()?;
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
                Ok(
                    crate::render::content::ContentItem::new(crate::render::safe(&item.text))
                        .style(item.style.native()?),
                )
            })
            .collect::<Result<_>>()?;
        let pages = self
            .pages
            .into_iter()
            .map(|page| page.into_iter().map(DocumentLine::native).collect())
            .collect::<Result<_>>()?;
        Ok(NativeDocument {
            blocks: self
                .blocks
                .into_iter()
                .map(DocumentBlock::native)
                .collect::<Result<_>>()?,
            lines,
            items,
            pages,
        })
    }
    pub(crate) fn capture(projection: crate::render::content::Projection) -> Self {
        Self {
            blocks: projection
                .blocks
                .into_iter()
                .map(DocumentBlock::capture)
                .collect(),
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

#[cfg(test)]
mod native_tests {
    use super::*;
    #[test]
    fn semantic_style_protocol_rejects_all_external_color_channels() {
        for input in [
            serde_json::json!({"groups":"ui.text"}),
            serde_json::json!({"groups":[],"color":"red"}),
        ] {
            assert!(serde_json::from_value::<DocumentStyle>(input).is_err());
        }
        for input in [
            serde_json::json!({"groups":["bad group"]}),
            serde_json::json!({"groups":vec!["ui.text";17]}),
            serde_json::json!({"foreground":"#010203"}),
            serde_json::json!({"foreground":"15"}),
            serde_json::json!({"foreground":"red"}),
            serde_json::json!({"background":"blue"}),
            serde_json::json!({"remove":1}),
        ] {
            assert!(
                serde_json::from_value::<DocumentStyle>(input)
                    .unwrap()
                    .native()
                    .is_err()
            );
        }
        let semantic: DocumentStyle =
            serde_json::from_value(serde_json::json!({"groups":["diagnostic.error"],"add":1}))
                .unwrap();
        assert_eq!(
            semantic.native().unwrap().groups.as_ref(),
            &vec!["diagnostic.error".to_string(), "text.bold".to_string()]
        );
        let serialized =
            serde_json::to_value(DocumentStyle::capture(Style::group("ui.title"))).unwrap();
        assert_eq!(serialized["groups"], serde_json::json!(["ui.title"]));
        assert!(serialized["foreground"].is_null() && serialized["background"].is_null());
    }
    #[test]
    fn native_payload_counter_matches_actual_json_including_blocks_and_escaping() {
        for alignment in [
            None,
            Some(Alignment::Left),
            Some(Alignment::Center),
            Some(Alignment::Right),
        ] {
            for card in [false, true] {
                let mut input = projection();
                input.lines[0].alignment = alignment;
                input.lines[0].spans.push(Span::styled(
                    "中文\n\t\u{1b}\"\\",
                    Style::group("syntax.string").add_modifier(Modifier::ITALIC),
                ));
                if card {
                    input.blocks = vec![NativeBlock {
                        lines: std::mem::take(&mut input.lines).into(),
                        card: Some((Style::group("tool.surface"), 2)),
                        ..Default::default()
                    }];
                    input.blocks[0].children = vec![NativeBlock {
                        table: Some(std::sync::Arc::new(NativeTable {
                            headings: vec![
                                Line::raw("field").alignment(alignment.unwrap_or(Alignment::Left)),
                            ],
                            rows: vec![vec![Line::styled(
                                "value\n\t\"中文",
                                Style::group("diagnostic.info"),
                            )]],
                        })),
                        ..Default::default()
                    }]
                    .into();
                    input.items.clear();
                    input.pages.clear();
                }
                let size = sizing::projection_size(&input);
                let document = Document::capture(input);
                assert_eq!(sizing::document_size(&document), size);
                assert_eq!(size, serde_json::to_vec(&document).unwrap().len());
            }
        }
    }
    fn projection() -> crate::render::content::Projection {
        crate::render::content::Projection {
            blocks: vec![],
            lines: vec![
                Line::from(vec![Span::styled(
                    "中文\x1b[31m 👩‍💻",
                    Style::group("syntax.keyword").add_modifier(Modifier::BOLD),
                )])
                .style(Style::group("tool.surface"))
                .alignment(Alignment::Center),
            ],
            items: vec![
                crate::render::content::ContentItem::new("item\x00".into())
                    .style(Style::group("diagnostic.success")),
            ],
            pages: vec![vec![Line::from("page\ttext")]],
        }
    }
    #[test]
    fn native_transfer_matches_typed_document_sanitization_and_styles() {
        use composition_compat::ComponentValue;
        let via_value =
            Document::from_value(Document::capture(projection()).into_value().unwrap()).unwrap();
        let expected = via_value.native().unwrap();
        let actual = NativeDocument::capture(projection()).unwrap();
        assert_eq!(actual.lines, expected.lines);
        assert_eq!(actual.pages, expected.pages);
        assert_eq!(actual.items, expected.items);
    }
    #[test]
    fn native_transfer_keeps_row_and_payload_limits() {
        assert!(
            NativeDocument::capture(crate::render::content::Projection {
                blocks: vec![],
                lines: vec![Line::from(""); 65_537],
                items: vec![],
                pages: vec![]
            })
            .is_err()
        );
        assert!(
            NativeDocument::capture(crate::render::content::Projection {
                blocks: vec![],
                lines: vec![Line::from("a".repeat(8_388_609))],
                items: vec![],
                pages: vec![]
            })
            .is_err()
        );
    }
}

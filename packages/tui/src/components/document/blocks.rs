//! 块级内容边界：先校验结构再转为拥有型文档，不接收Widget或终端控制序列
use super::*;

const MAX_BLOCKS: usize = 4096;
const MAX_LINES: usize = 65_536;

/// 已校验的块；宽度属于Window，因此转换时尚不折行
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct NativeBlock {
    /// 图表网格按显示列裁剪；连线不可交给段落折行器重排
    pub clip_grid: bool,
    /// 可信投影提交的原始附件引用；扩展正文不能伪造此字段。
    pub image: Option<magumu_session_api::ImageRef>,
    pub lines: std::sync::Arc<Vec<Line<'static>>>,
    pub card: Option<(Style, u16)>,
    pub(crate) card_continues_before: bool,
    pub(crate) card_continues_after: bool,
    pub table: Option<std::sync::Arc<NativeTable>>,
    /// 宿主签发的命中元数据，不从外部Document解析，也不授予业务执行能力
    pub tool: Option<ToolRef>,
    pub children: std::sync::Arc<Vec<NativeBlock>>,
}
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.tool.reference", version = 2)]
/// 宿主固定的工具历史身份；不能用当前同名工具或复用call ID替代
pub struct ToolRef {
    /// 原业务Run身份
    pub run: u64,
    /// 该Run内的工具调用身份
    pub call: String,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeTable {
    pub headings: Vec<Line<'static>>,
    pub rows: Vec<Vec<Line<'static>>>,
}
impl NativeBlock {
    /// 相同不可变来源可直接复用；新来源仍按完整值比较，保持编辑失效语义。
    pub(crate) fn same_contents(&self, other: &Self) -> bool {
        self.image == other.image
            && self.clip_grid == other.clip_grid
            && self.card == other.card
            && self.card_continues_before == other.card_continues_before
            && self.card_continues_after == other.card_continues_after
            && self.tool == other.tool
            && (std::sync::Arc::ptr_eq(&self.lines, &other.lines)
                || self.lines == other.lines)
            && match (&self.table, &other.table) {
                (None, None) => true,
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
                _ => false,
            }
            && (std::sync::Arc::ptr_eq(&self.children, &other.children)
                || self.children == other.children)
    }
    pub fn source_lines(
        &self,
    ) -> Box<dyn Iterator<Item = &Line<'static>> + '_> {
        Box::new(
            self.lines
                .iter()
                .chain(self.table.iter().flat_map(|table| {
                    table.headings.iter().chain(table.rows.iter().flatten())
                }))
                .chain(
                    self.children.iter().flat_map(NativeBlock::source_lines),
                ),
        )
    }
    pub fn depth(&self) -> usize {
        1 + self.children.iter().map(Self::depth).max().unwrap_or(0)
    }
    pub fn count(&self) -> usize {
        1 + self.children.iter().map(Self::count).sum::<usize>()
    }
    pub fn valid_shape(&self) -> bool {
        if self.card.as_ref().is_some_and(|(_, padding)| *padding > 4)
            || (!self.children.is_empty() && self.card.is_none())
        {
            return false;
        }
        if let Some(table) = &self.table
            && (self.card.is_some()
                || !self.lines.is_empty()
                || !self.children.is_empty()
                || table.headings.is_empty()
                || table.headings.len() > 32
                || table.rows.len() > 4096
                || table
                    .rows
                    .iter()
                    .any(|row| row.len() != table.headings.len()))
        {
            return false;
        }
        self.children.iter().all(Self::valid_shape)
    }
    pub fn sanitize(&mut self) {
        if !self
            .source_lines()
            .flat_map(|line| &line.spans)
            .any(|span| {
                span.content
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
            })
        {
            return;
        }
        fn clean(line: &mut Line<'static>) {
            for span in &mut line.spans {
                span.content = crate::render::safe(&span.content).into();
            }
        }
        for line in std::sync::Arc::make_mut(&mut self.lines) {
            clean(line);
        }
        if let Some(table) = &mut self.table {
            let table = std::sync::Arc::make_mut(table);
            for line in table
                .headings
                .iter_mut()
                .chain(table.rows.iter_mut().flatten())
            {
                clean(line);
            }
        }
        for block in std::sync::Arc::make_mut(&mut self.children) {
            block.sanitize();
        }
    }
}
pub(crate) trait BlockExt: Sized {
    fn lines(&self) -> impl Iterator<Item = &DocumentLine>;
    fn native(self) -> Result<NativeBlock>;
    fn capture(block: NativeBlock) -> Self;
}
impl BlockExt for DocumentBlock {
    fn lines(&self) -> impl Iterator<Item = &DocumentLine> {
        let (lines, rows): (&[DocumentLine], &[Vec<DocumentLine>]) = match self
        {
            Self::Text { lines } | Self::Card { lines, .. } => (lines, &[]),
            Self::Table { headings, rows } => (headings, rows),
        };
        lines.iter().chain(rows.iter().flatten())
    }
    fn native(self) -> Result<NativeBlock> {
        if let Self::Table { headings, rows } = self {
            return Ok(NativeBlock {
                table: Some(std::sync::Arc::new(NativeTable {
                    headings: headings
                        .into_iter()
                        .map(DocumentLine::native)
                        .collect::<Result<_>>()?,
                    rows: rows
                        .into_iter()
                        .map(|row| {
                            row.into_iter()
                                .map(DocumentLine::native)
                                .collect::<Result<_>>()
                        })
                        .collect::<Result<_>>()?,
                })),
                ..Default::default()
            });
        }
        let (lines, card) = match self {
            Self::Text { lines } => (lines, None),
            Self::Card {
                lines,
                blocks,
                style,
                padding,
            } => {
                if padding > 4 {
                    return Err(Error::InvalidOutput(
                        "卡片内边距不能超过4列".into(),
                    ));
                }
                return Ok(NativeBlock {
                    lines: lines
                        .into_iter()
                        .map(DocumentLine::native)
                        .collect::<Result<Vec<_>>>()?
                        .into(),
                    card: Some((style.native()?, padding)),
                    children: blocks
                        .into_iter()
                        .map(Self::native)
                        .collect::<Result<Vec<_>>>()?
                        .into(),
                    ..Default::default()
                });
            }
            Self::Table { .. } => unreachable!(),
        };
        Ok(NativeBlock {
            lines: lines
                .into_iter()
                .map(DocumentLine::native)
                .collect::<Result<Vec<_>>>()?
                .into(),
            card,
            ..Default::default()
        })
    }
    fn capture(block: NativeBlock) -> Self {
        if let Some(table) = block.table {
            return Self::Table {
                headings: table
                    .headings
                    .iter()
                    .cloned()
                    .map(DocumentLine::capture)
                    .collect(),
                rows: table
                    .rows
                    .iter()
                    .map(|row| {
                        row.iter().cloned().map(DocumentLine::capture).collect()
                    })
                    .collect(),
            };
        }
        let lines = block
            .lines
            .iter()
            .cloned()
            .map(DocumentLine::capture)
            .collect();
        match block.card {
            Some((style, padding)) => Self::Card {
                lines,
                blocks: block
                    .children
                    .iter()
                    .cloned()
                    .map(Self::capture)
                    .collect(),
                style: DocumentStyle::capture(style),
                padding,
            },
            None => Self::Text { lines },
        }
    }
}

pub(super) fn validate(document: &Document) -> Result<()> {
    if document.blocks.is_empty() {
        return Ok(());
    }
    if !document.lines.is_empty()
        || !document.items.is_empty()
        || !document.pages.is_empty()
    {
        return Err(Error::InvalidOutput(
            "blocks不能与lines/items/pages同时使用".into(),
        ));
    }
    fn flatten<'a>(
        blocks: &'a [DocumentBlock],
        depth: usize,
        output: &mut Vec<&'a DocumentBlock>,
    ) -> Result<()> {
        if depth > 8 {
            return Err(Error::InvalidOutput("文档块嵌套不能超过8层".into()));
        }
        for block in blocks {
            output.push(block);
            if output.len() > MAX_BLOCKS {
                return Err(Error::InvalidOutput("文档不能超过4096块".into()));
            }
            if let DocumentBlock::Card { blocks, .. } = block
                && !blocks.is_empty()
            {
                flatten(blocks, depth + 1, output)?;
            }
        }
        Ok(())
    }
    let mut all = Vec::new();
    flatten(&document.blocks, 1, &mut all)?;
    let count = all.iter().try_fold(0usize, |count, block| {
        count.checked_add(block.lines().count())
    });
    for block in &all {
        if let DocumentBlock::Table { headings, rows } = block
            && (headings.is_empty()
                || headings.len() > 32
                || rows.len() > 4096
                || rows.iter().any(|row| row.len() != headings.len()))
        {
            return Err(Error::InvalidOutput(
                "表格要求1..32列、最多4096行，单元格数必须与表头一致".into(),
            ));
        }
    }
    if document.blocks.len() > MAX_BLOCKS
        || count.is_none_or(|count| count > MAX_LINES)
    {
        return Err(Error::InvalidOutput(
            "块文档超过4096块或65536行，请分页读取".into(),
        ));
    }
    Ok(())
}

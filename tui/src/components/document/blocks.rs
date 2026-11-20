//! 块级内容边界：先校验结构再转为拥有型文档，不接收Widget或终端控制序列
use super::*;

const MAX_BLOCKS: usize = 4096;
const MAX_LINES: usize = 65_536;

/// 文本块与卡片共享样式行；卡片只增加布局，不改变正文内容
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocumentBlock {
    Text {
        lines: Vec<DocumentLine>,
    },
    Card {
        lines: Vec<DocumentLine>,
        #[serde(default)]
        style: DocumentStyle,
        #[serde(default = "default_padding")]
        padding: u16,
    },
}
fn default_padding() -> u16 {
    1
}

/// 已校验的块；宽度属于Window，因此转换时尚不折行
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeBlock {
    pub lines: std::sync::Arc<Vec<Line<'static>>>,
    pub card: Option<(Style, u16)>,
}
impl DocumentBlock {
    fn lines(&self) -> &[DocumentLine] {
        match self {
            Self::Text { lines } | Self::Card { lines, .. } => lines,
        }
    }
    pub(super) fn native(self) -> Result<NativeBlock> {
        let (lines, card) = match self {
            Self::Text { lines } => (lines, None),
            Self::Card {
                lines,
                style,
                padding,
            } => {
                if padding > 4 {
                    return Err(Error::InvalidOutput("卡片内边距不能超过4列".into()));
                }
                (lines, Some((style.native()?, padding)))
            }
        };
        Ok(NativeBlock {
            lines: lines
                .into_iter()
                .map(DocumentLine::native)
                .collect::<Result<Vec<_>>>()?
                .into(),
            card,
        })
    }
    pub(super) fn capture(block: NativeBlock) -> Self {
        let lines = block
            .lines
            .iter()
            .cloned()
            .map(DocumentLine::capture)
            .collect();
        match block.card {
            Some((style, padding)) => Self::Card {
                lines,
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
    if !document.lines.is_empty() || !document.items.is_empty() || !document.pages.is_empty() {
        return Err(Error::InvalidOutput(
            "blocks不能与lines/items/pages同时使用".into(),
        ));
    }
    let count = document.blocks.iter().try_fold(0usize, |count, block| {
        count.checked_add(block.lines().len())
    });
    if document.blocks.len() > MAX_BLOCKS || count.is_none_or(|count| count > MAX_LINES) {
        return Err(Error::InvalidOutput(
            "块文档超过4096块或65536行，请分页读取".into(),
        ));
    }
    Ok(())
}

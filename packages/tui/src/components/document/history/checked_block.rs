//! Structural certificates retain weak immutable sources and exact metadata.
use super::*;

pub(super) struct CheckedBlock {
    source: Contents,
    cleaned: Contents,
    metadata: NativeBlock,
    depth: usize,
    pub(super) bytes: usize,
    // Only sanitized replacements own data; ordinary certificates stay weak.
    _sanitized: Option<NativeBlock>,
}
struct Contents {
    lines: Weak<Vec<Line<'static>>>,
    children: Weak<Vec<NativeBlock>>,
    table: Option<Weak<NativeTable>>,
}
impl Contents {
    fn new(block: &NativeBlock) -> Self {
        Self {
            lines: Arc::downgrade(&block.lines),
            children: Arc::downgrade(&block.children),
            table: block.table.as_ref().map(Arc::downgrade),
        }
    }
    fn matches(&self, block: &NativeBlock) -> bool {
        self.lines.as_ptr() == Arc::as_ptr(&block.lines)
            && self.children.as_ptr() == Arc::as_ptr(&block.children)
            && match (&self.table, &block.table) {
                (None, None) => true,
                (Some(a), Some(b)) => a.as_ptr() == Arc::as_ptr(b),
                _ => false,
            }
    }
    fn restore(&self, block: &mut NativeBlock) -> Option<()> {
        let lines = self.lines.upgrade()?;
        let children = self.children.upgrade()?;
        let table = match &self.table {
            Some(table) => Some(table.upgrade()?),
            None => None,
        };
        block.lines = lines;
        block.children = children;
        block.table = table;
        Some(())
    }
}
impl CheckedBlock {
    pub(super) fn new(
        source: &NativeBlock,
        cleaned: &NativeBlock,
        depth: usize,
        bytes: usize,
    ) -> Self {
        Self {
            source: Contents::new(source),
            cleaned: Contents::new(cleaned),
            metadata: NativeBlock {
                clip_grid: source.clip_grid,
                image: source.image.clone(),
                card: source.card.clone(),
                card_continues_before: source.card_continues_before,
                card_continues_after: source.card_continues_after,
                tool: source.tool.clone(),
                ..Default::default()
            },
            depth,
            bytes,
            _sanitized: (!Contents::new(source).matches(cleaned))
                .then(|| cleaned.clone()),
        }
    }
    pub(super) fn alive(&self) -> bool {
        self.source.lines.strong_count() > 0
            && self.source.children.strong_count() > 0
            && self
                .source
                .table
                .as_ref()
                .is_none_or(|table| table.strong_count() > 0)
    }
    pub(super) fn reuse(&self, block: &mut NativeBlock, depth: usize) -> bool {
        if self.depth != depth
            || !self.source.matches(block)
            || self.metadata.clip_grid != block.clip_grid
            || self.metadata.image != block.image
            || self.metadata.card != block.card
            || self.metadata.card_continues_before
                != block.card_continues_before
            || self.metadata.card_continues_after != block.card_continues_after
            || self.metadata.tool != block.tool
        {
            return false;
        }
        self.cleaned.restore(block).is_some()
    }
}

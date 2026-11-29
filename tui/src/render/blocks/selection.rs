//! 卡片折行和padding保留原行字节；选择不把装饰空格写入正文。
use super::*;
use crate::scene::{self, text::SourceMap};

impl BlockLayout {
    pub(crate) fn source_prefix(&self, index: usize) -> u64 {
        index
            .checked_sub(1)
            .and_then(|i| self.source_hashes.get(i))
            .copied()
            .unwrap_or(0)
    }
    pub(crate) fn source(&self, index: usize) -> Option<&Line<'static>> {
        self.sources.get(index).map(AsRef::as_ref)
    }
}
fn original(line: &Line<'static>, sources: &mut Vec<Arc<Line<'static>>>) -> Line<'static> {
    let index = sources.len();
    let mut output = line.clone();
    let bytes = line.spans.iter().map(|s| s.content.len()).sum::<usize>();
    let range = line.copy_range.clone().unwrap_or(0..bytes);
    if line.copy_range.as_ref().is_none_or(|r| !r.is_empty()) {
        sources.push(Arc::new(line.clone()));
    }
    let ranges = if range.is_empty() {
        vec![]
    } else {
        vec![(range.clone(), 0..range.len())]
    };
    output.source_map = Some(SourceMap {
        line: index,
        ranges,
    });
    output
}
pub(super) fn layout(
    block: &NativeBlock,
    width: u16,
    sources: &mut Vec<Arc<Line<'static>>>,
) -> Vec<Line<'static>> {
    if let Some(table) = &block.table {
        return table::mapped(table, width as usize, sources);
    }
    let own = block
        .lines
        .iter()
        .map(|line| original(line, sources))
        .collect::<Vec<_>>();
    let Some((style, requested)) = &block.card else {
        return if block.clip_grid {
            own.iter()
                .map(|line| {
                    let mut clipped = clip_grid(line, width);
                    clipped.source_map = line.source_map.clone();
                    clipped
                })
                .collect()
        } else {
            own
        };
    };
    let padding = (*requested).min(width.saturating_sub(1) / 2) as usize;
    let body_width = width as usize - padding * 2;
    let mut body = own;
    for child in block.children.iter() {
        body.extend(layout(child, body_width as u16, sources));
    }
    let mut output = vec![decoration(width, style)];
    for line in body {
        output.extend(card_rows(&line, body_width, width as usize, padding, style));
    }
    output.push(decoration(width, style));
    output
}
fn decoration(width: u16, style: &Style) -> Line<'static> {
    let mut line = blank(width, style.clone());
    line.source_map = Some(SourceMap::default());
    line.copy_range = Some(0..0);
    line
}
pub(super) fn card_rows(
    line: &Line<'static>,
    width: usize,
    full: usize,
    padding: usize,
    style: &Style,
) -> Vec<Line<'static>> {
    let runs = line
        .spans
        .iter()
        .map(|span| scene::Run {
            text: span.content.to_string(),
            highlight: None,
            groups: line
                .style
                .clone()
                .patch(span.style.clone())
                .groups
                .as_ref()
                .clone(),
        })
        .collect();
    let node = scene::Node {
        id: 1,
        click: None,
        highlight: None,
        geometry: Default::default(),
        content: scene::Content::Text {
            runs,
            overflow: scene::Overflow::Wrap,
        },
    };
    let mut origin = line.source_map.as_ref().map(SourceMap::cursor);
    scene::flow::rows(&node, width.max(1) as u16)
        .expect("已校验卡片行")
        .into_iter()
        .map(|row| {
            let spans = row
                .fragments
                .iter()
                .map(|fragment| {
                    Span::styled(
                        fragment.text.clone(),
                        Style {
                            groups: Arc::new(fragment.groups.clone()),
                        },
                    )
                })
                .collect();
            let mut result = pad_row(spans, full, padding, style.clone(), line.alignment);
            let left = result.spans.first().map_or(0, |s| s.content.len());
            let mut map = SourceMap {
                line: line.source_map.as_ref().map_or(0, |m| m.line),
                ranges: vec![],
            };
            let text = row
                .fragments
                .iter()
                .map(|f| f.text.as_str())
                .collect::<String>();
            let mut display = left;
            let mut column = 0u16;
            let mut cells = row.sources.iter().peekable();
            for glyph in text.graphemes(true) {
                while cells
                    .peek()
                    .is_some_and(|cell| cell.column.saturating_add(cell.width) <= column)
                {
                    cells.next();
                }
                if let Some((cell, origin)) = cells.peek().zip(origin.as_mut()) {
                    if let Some(source) = origin.map_range(&cell.bytes) {
                        map.ranges.push((display..display + glyph.len(), source));
                    }
                }
                display += glyph.len();
                column = column.saturating_add(glyph.width() as u16);
            }
            result.source_map = Some(map);
            result
        })
        .collect()
}

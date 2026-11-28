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
        // 表格单元具有独立来源；当前语义表格仍由原布局计算列宽。
        let output = table::layout(table, width as usize);
        for line in table.headings.iter().chain(table.rows.iter().flatten()) {
            let _ = original(line, sources);
        }
        return output;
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
fn card_rows(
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
            for (offset, glyph) in text.grapheme_indices(true) {
                let column = text[..offset].width() as u16;
                let cell = row
                    .sources
                    .iter()
                    .find(|c| c.column <= column && column < c.column.saturating_add(c.width));
                if let Some((cell, origin)) = cell.zip(line.source_map.as_ref()) {
                    if let Some((_, byte)) = origin.point(cell.bytes.start) {
                        let length = cell.bytes.len();
                        map.ranges
                            .push((display..display + glyph.len(), byte..byte + length));
                    }
                }
                display += glyph.len();
            }
            result.source_map = Some(map);
            result
        })
        .collect()
}

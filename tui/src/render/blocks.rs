//! 上层卡片/表格适配只产出语义文本，统一交给scene节点布局与单元格绘制
use crate::components::document::NativeBlock;
use crate::scene::text::{Line, Span, Style};
use ratatui::layout::Alignment;
use std::{borrow::Cow, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
mod selection;
mod table;

/// 每个可见Buffer/宽度独立缓存。稳定块前缀不重复排版，追加流式尾块只更新后缀
#[derive(Default, Clone)]
pub(crate) struct BlockLayout {
    revision: Option<u64>,
    blocks: Vec<NativeBlock>,
    ends: Vec<usize>,
    lines: Arc<Vec<Arc<Line<'static>>>>,
    sources: Vec<Arc<Line<'static>>>,
    source_ends: Vec<usize>,
    source_hashes: Vec<u64>,
    images: Vec<ImagePlacement>,
}
pub(crate) struct ReadingAnchor {
    index: usize,
    block: NativeBlock,
    offset: usize,
}
impl BlockLayout {
    pub fn anchor(&self, line: usize) -> Option<ReadingAnchor> {
        let index = self.ends.partition_point(|end| *end <= line);
        Some(ReadingAnchor {
            index,
            block: self.blocks.get(index)?.clone(),
            offset: line.saturating_sub(
                index.checked_sub(1).map_or(0, |index| self.ends[index]),
            ),
        })
    }
    pub fn resolve(&self, anchor: &ReadingAnchor) -> usize {
        let same = |block: &NativeBlock| match &anchor.block.tool {
            Some(tool) => block.tool.as_ref() == Some(tool),
            None => Arc::ptr_eq(&block.lines, &anchor.block.lines),
        };
        let index = if self.blocks.get(anchor.index).is_some_and(same) {
            anchor.index
        } else {
            self.blocks.iter().position(same).unwrap_or(
                anchor.index.min(self.blocks.len().saturating_sub(1)),
            )
        };
        let start = index.checked_sub(1).map_or(0, |index| self.ends[index]);
        start
            + anchor.offset.min(
                self.ends
                    .get(index)
                    .copied()
                    .unwrap_or(start)
                    .saturating_sub(start + 1),
            )
    }
    pub fn current(&self, revision: u64) -> bool {
        self.revision == Some(revision)
    }
    pub fn tool_at_line(
        &self,
        line: usize,
    ) -> Option<crate::components::document::ToolRef> {
        self.blocks
            .get(self.ends.partition_point(|end| *end <= line))?
            .tool
            .clone()
    }
    pub fn update(
        &mut self,
        revision: u64,
        width: u16,
        blocks: &[NativeBlock],
    ) -> Arc<Vec<Arc<Line<'static>>>> {
        if self.revision == Some(revision) {
            return self.lines.clone();
        }
        let common = self
            .blocks
            .iter()
            .zip(blocks)
            .take_while(|(old, new)| old.same_contents(new))
            .count();
        let lines = Arc::make_mut(&mut self.lines);
        lines.truncate(common.checked_sub(1).map_or(0, |last| self.ends[last]));
        self.blocks.truncate(common);
        self.ends.truncate(common);
        self.sources.truncate(
            common
                .checked_sub(1)
                .map_or(0, |last| self.source_ends[last]),
        );
        self.source_ends.truncate(common);
        self.source_hashes.truncate(self.sources.len());
        for block in &blocks[common..] {
            lines.extend(
                selection::layout(block, width.max(1), &mut self.sources)
                    .into_iter()
                    .map(Arc::new),
            );
            self.ends.push(lines.len());
            self.source_ends.push(self.sources.len());
            for line in &self.sources[self.source_hashes.len()..] {
                let previous = self.source_hashes.last().copied().unwrap_or(0);
                self.source_hashes
                    .push(crate::scene::text::prefix_hash(previous, line));
            }
            self.blocks.push(block.clone());
        }
        self.revision = Some(revision);
        self.images.clear();
        for (index, block) in self.blocks.iter().enumerate() {
            let row = index.checked_sub(1).map_or(0, |i| self.ends[i]);
            collect_images(block, width, 0, row, &mut self.images);
        }
        self.lines.clone()
    }
}
/// 几何计数与测试共用正式源映射布局，避免两套排版高度产生偏移。
pub(super) fn layout_block(
    block: &NativeBlock,
    width: u16,
) -> Vec<Line<'static>> {
    selection::layout(block, width, &mut vec![])
}

impl BlockLayout {
    /// 图片框以逻辑行定位；最终屏幕坐标由同一WrappedLines前缀索引转换。
    pub(crate) fn images(&self) -> &[ImagePlacement] {
        &self.images
    }
}

#[derive(Clone)]
pub(crate) struct ImagePlacement {
    pub image: magumu_orchestration::ImageRef,
    pub row: usize,
    pub x: u16,
    pub width: u16,
}

fn collect_images(
    block: &NativeBlock,
    width: u16,
    x: u16,
    row: usize,
    output: &mut Vec<ImagePlacement>,
) {
    // 普通卡片没有图像时不重复排版它的正文；流式文本热路径直接跳过。
    if !has_image(block) {
        return;
    }
    if let Some(image) = &block.image {
        output.push(ImagePlacement {
            image: image.clone(),
            row: row + block.lines.len(),
            x,
            width,
        });
        return;
    }
    let Some((_, requested)) = &block.card else {
        return;
    };
    let padding = (*requested).min(width.saturating_sub(1) / 2);
    let body = width.saturating_sub(padding * 2).max(1);
    let mut row = row
        + 1
        + block
            .lines
            .iter()
            .map(|line| wrap_card_line(line, body as usize).len())
            .sum::<usize>();
    for child in block.children.iter() {
        collect_images(child, body, x + padding, row, output);
        row += layout_block(child, body).len();
    }
}

fn has_image(block: &NativeBlock) -> bool {
    block.image.is_some() || block.children.iter().any(has_image)
}
/// 字素作为不可分单元，宽字跨右边界时不输出半个字符
fn clip_grid(line: &Line<'_>, width: u16) -> Line<'static> {
    let mut remaining = width as usize;
    let mut spans = Vec::new();
    for span in &line.spans {
        let mut text = String::new();
        for grapheme in span.content.graphemes(true) {
            let cells = grapheme.width();
            if cells > remaining {
                spans.push(Span::styled(text, span.style.clone()));
                return Line::from(spans).style(line.style.clone());
            }
            remaining -= cells;
            text.push_str(grapheme);
        }
        spans.push(Span::styled(text, span.style.clone()));
    }
    Line::from(spans).style(line.style.clone())
}

/// 对卡片逐字素折行，padding在此之前扣除；计数和绘制均使用这些实际行
fn wrap_card_line(line: &Line<'_>, width: usize) -> Vec<Vec<Span<'static>>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut used = 0;
    let text = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>();
    let mut span_index = 0;
    let mut end = line.spans.first().map_or(0, |span| span.content.len());
    for (offset, grapheme) in text.grapheme_indices(true) {
        while offset >= end && span_index + 1 < line.spans.len() {
            span_index += 1;
            end += line.spans[span_index].content.len();
        }
        if grapheme == "\n" {
            rows.push(std::mem::take(&mut row));
            used = 0;
            continue;
        }
        let style = line
            .style
            .clone()
            .patch(line.spans[span_index].style.clone());
        // tab先展开再逐格排版，卡片和表格与正文使用同一四列stop。
        let expanded = if grapheme == "\t" {
            Cow::Owned(" ".repeat(4 - used % 4))
        } else {
            Cow::Borrowed(grapheme)
        };
        for glyph in expanded.graphemes(true) {
            if used + glyph.width() > width && used > 0 {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            let symbol = if glyph.width() > width { "�" } else { glyph };
            push_card_span(&mut row, symbol, &style);
            used += symbol.width();
        }
    }
    rows.push(row);
    rows
}
/// 合并相邻同语义片段；组合字素在跨span拼接后才分段。
fn push_card_span(row: &mut Vec<Span<'static>>, symbol: &str, style: &Style) {
    if let Some(last) = row.last_mut().filter(|last| last.style == *style) {
        last.content.to_mut().push_str(symbol);
    } else {
        row.push(Span::styled(symbol.to_owned(), style.clone()));
    }
}
fn pad_row(
    mut row: Vec<Span<'static>>,
    width: usize,
    padding: usize,
    style: Style,
    alignment: Option<Alignment>,
) -> Line<'static> {
    let used = row.iter().map(|span| span.content.width()).sum::<usize>();
    let extra = width.saturating_sub(padding * 2 + used);
    let left = padding
        + match alignment {
            Some(Alignment::Center) => extra / 2,
            Some(Alignment::Right) => extra,
            _ => 0,
        };
    let right = width.saturating_sub(left + used);
    row.insert(0, Span::styled(" ".repeat(left), style.clone()));
    row.push(Span::styled(" ".repeat(right), style.clone()));
    Line::from(row).style(style)
}
fn blank(width: u16, style: Style) -> Line<'static> {
    Line::styled(" ".repeat(width as usize), style)
}

#[cfg(test)]
mod tests;

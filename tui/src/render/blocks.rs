//! 块布局以窗口内宽为输入，输出已经折好的卡片行；滚动与背景使用同一高度
use crate::components::document::NativeBlock;
use ratatui::{
    layout::Alignment,
    style::Style,
    text::{Line, Span},
};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// 每个可见Buffer/宽度独立缓存。稳定块前缀不重复排版，追加流式尾块只更新后缀
#[derive(Default, Clone)]
pub(crate) struct BlockLayout {
    revision: Option<u64>,
    blocks: Vec<NativeBlock>,
    ends: Vec<usize>,
    lines: Arc<Vec<Line<'static>>>,
}
impl BlockLayout {
    pub fn lines(&self) -> Arc<Vec<Line<'static>>> {
        self.lines.clone()
    }
    pub fn update(
        &mut self,
        revision: u64,
        width: u16,
        blocks: &[NativeBlock],
    ) -> Arc<Vec<Line<'static>>> {
        if self.revision == Some(revision) {
            return self.lines.clone();
        }
        let common = self
            .blocks
            .iter()
            .zip(blocks)
            .take_while(|(old, new)| old == new)
            .count();
        let lines = Arc::make_mut(&mut self.lines);
        lines.truncate(common.checked_sub(1).map_or(0, |last| self.ends[last]));
        self.blocks.truncate(common);
        self.ends.truncate(common);
        for block in &blocks[common..] {
            lines.extend(layout_block(block, width.max(1)));
            self.ends.push(lines.len());
            self.blocks.push(block.clone());
        }
        self.revision = Some(revision);
        self.lines.clone()
    }
}
fn layout_block(block: &NativeBlock, width: u16) -> Vec<Line<'static>> {
    // 普通正文继续使用可见范围Paragraph索引，不提前排版整份助手回复
    let Some((style, requested)) = block.card else {
        return block.lines.as_ref().clone();
    };
    let padding = requested.min(width.saturating_sub(1) / 2) as usize;
    let body_width = width as usize - padding * 2;
    let mut output = vec![blank(width, style)];
    for line in block.lines.iter() {
        output.extend(
            wrap_card_line(line, body_width)
                .into_iter()
                .map(|row| pad_row(row, width as usize, padding, style, line.alignment)),
        );
    }
    output.push(blank(width, style));
    output
}

/// 对卡片逐字素折行，padding在此之前扣除；计数和绘制均使用这些实际行
fn wrap_card_line(line: &Line<'_>, width: usize) -> Vec<Vec<Span<'static>>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut used = 0;
    for span in &line.spans {
        for grapheme in span.content.graphemes(true) {
            let count = grapheme.width();
            if used + count > width && used > 0 {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            // 极窄窗口不能容纳宽字，显示明确占位，不能越界写下一列
            let (symbol, count) = if count > width {
                ("�", 1)
            } else {
                (grapheme, count)
            };
            let style = line.style.patch(span.style);
            if let Some(last) = row
                .last_mut()
                .filter(|last: &&mut Span<'static>| last.style == style)
            {
                last.content.to_mut().push_str(symbol);
            } else {
                row.push(Span::styled(symbol.to_owned(), style));
            }
            used += count;
        }
    }
    rows.push(row);
    rows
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
    row.insert(0, Span::styled(" ".repeat(left), style));
    row.push(Span::styled(" ".repeat(right), style));
    Line::from(row).style(style)
}
fn blank(width: u16, style: Style) -> Line<'static> {
    Line::styled(" ".repeat(width as usize), style)
}

/// Ratatui清空宽字的后续单元格时会重置样式；补回背景以免卡片出现未着色孔洞
pub(crate) fn restore_wide_backgrounds(cells: &mut ratatui::buffer::Buffer) {
    let area = cells.area;
    for y in area.y..area.bottom() {
        let mut continuation = 0;
        let mut background = ratatui::style::Color::Reset;
        for x in area.x..area.right() {
            let cell = &mut cells[(x, y)];
            if continuation > 0 {
                cell.bg = background;
                continuation -= 1;
                continue;
            }
            continuation = cell.symbol().width().saturating_sub(1);
            background = cell.bg;
        }
    }
}
#[cfg(test)]
mod tests;

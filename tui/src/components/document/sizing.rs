//! 原生文档按同一JSON格式计算字节数，不为了检查载荷又把全部样式转字符串再转回来
use super::*;
#[derive(Default)]
struct Counter;
fn text(value: &str) -> usize {
    2 + value.len()
        + value
            .bytes()
            .map(|byte| match byte {
                b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 1,
                0..=31 => 5,
                _ => 0,
            })
            .sum::<usize>()
}
fn array<T>(items: &[T], mut size: impl FnMut(&T) -> usize) -> usize {
    items.iter().map(&mut size).sum::<usize>() + items.len().saturating_sub(1)
}
impl Counter {
    fn style(&mut self, style: &Style) -> usize {
        r#"{"foreground":null,"background":null,"add":0,"remove":0}"#.len()
            + if style.groups.is_empty() {
                0
            } else {
                ",\"groups\":[]".len()
                    + array(&style.groups, |group| text(group))
            }
    }
    fn line(&mut self, line: &Line<'_>) -> usize {
        let alignment = match line.alignment {
            None => 4,
            Some(Alignment::Left) => text("left"),
            Some(Alignment::Center) => text("center"),
            Some(Alignment::Right) => text("right"),
        };
        r#"{"spans":[],"style":,"alignment":}"#.len()
            + array(&line.spans, |span| {
                r#"{"text":,"style":}"#.len()
                    + text(&span.content)
                    + self.style(&span.style)
            })
            + self.style(&line.style)
            + alignment
    }
    fn block(&mut self, block: &NativeBlock) -> usize {
        if let Some(table) = &block.table {
            return r#"{"kind":"table","headings":[],"rows":[]}"#.len()
                + array(&table.headings, |line| self.line(line))
                + array(&table.rows, |row| {
                    2 + array(row, |line| self.line(line))
                });
        }
        let lines = array(&block.lines, |line| self.line(line));
        match &block.card {
            None => r#"{"kind":"text","lines":[]}"#.len() + lines,
            Some((style, padding)) => {
                r#"{"kind":"card","lines":[],"style":,"padding":}"#.len()
                    + lines
                    + self.style(style)
                    + padding.to_string().len()
                    + if block.children.is_empty() {
                        0
                    } else {
                        ",\"blocks\":[]".len()
                            + array(&block.children, |child| self.block(child))
                    }
            }
        }
    }
}
pub(super) fn projection_size(
    projection: &crate::render::content::Projection,
) -> usize {
    let mut counter = Counter;
    r#"{"blocks":[],"lines":[],"items":[],"pages":[]}"#.len()
        + array(&projection.blocks, |block| counter.block(block))
        + array(&projection.lines, |line| counter.line(line))
        + array(&projection.items, |item| {
            r#"{"text":,"style":}"#.len()
                + text(&item.text)
                + counter.style(&item.style)
        })
        + array(&projection.pages, |page| {
            2 + array(page, |line| counter.line(line))
        })
}

pub(super) fn line_size(line: &Line<'_>) -> usize {
    Counter.line(line)
}

/// 大单行每16KiB检查取消；成本与正式JSON计数保持逐字节相同。
pub(super) fn line_size_cancelled(
    line: &Line<'_>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<usize> {
    let alignment = match line.alignment {
        None => 4,
        Some(Alignment::Left) => text("left"),
        Some(Alignment::Center) => text("center"),
        Some(Alignment::Right) => text("right"),
    };
    let mut cost = r#"{"spans":[],"style":,"alignment":}"#.len()
        + Counter.style(&line.style)
        + alignment
        + line.spans.len().saturating_sub(1);
    for span in &line.spans {
        cost += r#"{"text":,"style":}"#.len()
            + Counter.style(&span.style)
            + 2
            + span.content.len();
        for chunk in span.content.as_bytes().chunks(16_384) {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            cost += chunk
                .iter()
                .map(|byte| match byte {
                    b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 1,
                    0..=31 => 5,
                    _ => 0,
                })
                .sum::<usize>();
        }
    }
    Ok(cost)
}

/// 与历史载荷预算一致的字节计数；不分配整份编码结果
pub(super) fn document_size(document: &Document) -> usize {
    fn style(style: &DocumentStyle) -> usize {
        r#"{"foreground":,"background":,"add":,"remove":}"#.len()
            + style.foreground.as_ref().map_or(4, |value| text(value))
            + style.background.as_ref().map_or(4, |value| text(value))
            + style.add.to_string().len()
            + style.remove.to_string().len()
            + if style.groups.is_empty() {
                0
            } else {
                ",\"groups\":[]".len()
                    + array(&style.groups, |value| text(value))
            }
    }
    fn line(line: &DocumentLine) -> usize {
        r#"{"spans":[],"style":,"alignment":}"#.len()
            + array(&line.spans, |span| {
                r#"{"text":,"style":}"#.len()
                    + text(&span.text)
                    + style(&span.style)
            })
            + style(&line.style)
            + line.alignment.as_ref().map_or(4, |value| text(value))
    }
    fn block(value: &DocumentBlock) -> usize {
        match value {
            DocumentBlock::Text { lines } => {
                r#"{"kind":"text","lines":[]}"#.len() + array(lines, line)
            }
            DocumentBlock::Card {
                lines,
                blocks,
                style: value,
                padding,
            } => {
                r#"{"kind":"card","lines":[],"style":,"padding":}"#.len()
                    + array(lines, line)
                    + style(value)
                    + padding.to_string().len()
                    + if blocks.is_empty() {
                        0
                    } else {
                        ",\"blocks\":[]".len() + array(blocks, block)
                    }
            }
            DocumentBlock::Table { headings, rows } => {
                r#"{"kind":"table","headings":[],"rows":[]}"#.len()
                    + array(headings, line)
                    + array(rows, |row| 2 + array(row, line))
            }
        }
    }
    r#"{"blocks":[],"lines":[],"items":[],"pages":[]}"#.len()
        + array(&document.blocks, block)
        + array(&document.lines, line)
        + array(&document.items, |item| {
            r#"{"text":,"style":}"#.len()
                + text(&item.text)
                + style(&item.style)
        })
        + array(&document.pages, |page| 2 + array(page, line))
}

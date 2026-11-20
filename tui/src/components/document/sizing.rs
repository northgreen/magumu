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
    fn style(&mut self, style: Style) -> usize {
        r#"{"foreground":,"background":,"add":,"remove":}"#.len()
            + color(style.fg)
            + color(style.bg)
            + number(style.add_modifier.bits())
            + number(style.sub_modifier.bits())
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
                r#"{"text":,"style":}"#.len() + text(&span.content) + self.style(span.style)
            })
            + self.style(line.style)
            + alignment
    }
    fn block(&mut self, block: &NativeBlock) -> usize {
        if let Some(table) = &block.table {
            return r#"{"kind":"table","headings":[],"rows":[]}"#.len()
                + array(&table.headings, |line| self.line(line))
                + array(&table.rows, |row| 2 + array(row, |line| self.line(line)));
        }
        let lines = array(&block.lines, |line| self.line(line));
        match block.card {
            None => r#"{"kind":"text","lines":[]}"#.len() + lines,
            Some((style, padding)) => {
                r#"{"kind":"card","lines":[],"style":,"padding":}"#.len()
                    + lines
                    + self.style(style)
                    + padding.to_string().len()
                    + if block.children.is_empty() {
                        0
                    } else {
                        ",\"blocks\":[]".len() + array(&block.children, |child| self.block(child))
                    }
            }
        }
    }
}
pub(super) fn projection_size(projection: &crate::render::content::Projection) -> usize {
    let mut counter = Counter;
    r#"{"blocks":[],"lines":[],"items":[],"pages":[]}"#.len()
        + array(&projection.blocks, |block| counter.block(block))
        + array(&projection.lines, |line| counter.line(line))
        + array(&projection.items, |item| {
            r#"{"text":,"style":}"#.len() + text(&item.text) + counter.style(item.style)
        })
        + array(&projection.pages, |page| {
            2 + array(page, |line| counter.line(line))
        })
}
fn number(value: u16) -> usize {
    value.checked_ilog10().map_or(1, |power| power as usize + 1)
}
fn color(value: Option<Color>) -> usize {
    match value {
        None => 4,
        Some(Color::Rgb(..)) => 9,
        Some(Color::Indexed(index)) => 2 + number(index as u16),
        Some(color) => 2 + color.to_string().len(),
    }
}

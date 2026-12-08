//! 表格宽列与窄字段共用稳定逻辑row，列间tab属于阅读源，装饰只属于几何。
//! 窄字段的重复标题是装饰，值仍引用原row中的列范围；resize不重编号源row。
use super::*;
use crate::components::document::NativeTable;
use crate::scene::text::{RawSource, SourceMap};
use ratatui::style::Modifier;

#[cfg(test)]
mod selection_tests;

/// 原始源列表每个逻辑row恰占一项，索引与宽度和字段回退无关。
pub(super) fn mapped(
    table: &NativeTable,
    width: usize,
    sources: &mut Vec<Arc<Line<'static>>>,
) -> Vec<Line<'static>> {
    let columns = table.headings.len();
    if columns == 0 {
        return vec![];
    }
    let first = sources.len();
    sources.push(Arc::new(reading_row(&table.headings)));
    sources.extend(table.rows.iter().map(|row| Arc::new(reading_row(row))));
    if width < columns * 3 + 3 * columns.saturating_sub(1) {
        return fields(table, width.max(1), first);
    }
    let widths = column_widths(table, width);
    let mut output = row(&table.headings, &widths, true, first);
    let mut separator = Line::styled(
        widths
            .iter()
            .map(|width| "─".repeat(*width))
            .collect::<Vec<_>>()
            .join("─┼─"),
        Style::group("ui.muted"),
    );
    separator.source_map = Some(SourceMap::default());
    separator.copy_range = Some(0..0);
    output.push(separator);
    for (index, cells) in table.rows.iter().enumerate() {
        output.extend(row(cells, &widths, false, first + index + 1));
    }
    output
}
fn column_widths(table: &NativeTable, width: usize) -> Vec<usize> {
    let columns = table.headings.len();
    let desired = (0..columns)
        .map(|column| {
            std::iter::once(&table.headings[column])
                .chain(table.rows.iter().filter_map(|row| row.get(column)))
                .map(Line::width)
                .max()
                .unwrap_or(3)
                .clamp(3, 120)
        })
        .collect::<Vec<_>>();
    let mut widths = vec![3; columns];
    let mut remaining = width.saturating_sub(3 * (columns - 1) + 3 * columns);
    while remaining > 0 {
        let mut changed = false;
        for column in 0..columns {
            if remaining > 0 && widths[column] < desired[column] {
                widths[column] += 1;
                remaining -= 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    widths
}
/// 一条稳定row的阅读文本保留cell内换行/缩进，列间只插入tab。
fn reading_row(cells: &[Line<'static>]) -> Line<'static> {
    let mut spans = Vec::new();
    let mut raw: Option<RawSource> = None;
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("\t"));
        }
        spans.extend(cell.spans.clone());
        if let Some(source) = &cell.raw_source {
            raw = match raw {
                Some(mut previous)
                    if Arc::ptr_eq(&previous.text, &source.text) =>
                {
                    previous.range.start =
                        previous.range.start.min(source.range.start);
                    previous.range.end =
                        previous.range.end.max(source.range.end);
                    Some(previous)
                }
                None => Some(source.clone()),
                // 来源身份不同不能伪装成同一份Markdown，沿阅读字节复制。
                Some(_) => return Line::from(joined_spans(cells)),
            };
        }
    }
    let mut line = Line::from(spans);
    line.raw_source = raw;
    line
}
fn joined_spans(cells: &[Line<'static>]) -> Vec<Span<'static>> {
    cells
        .iter()
        .enumerate()
        .flat_map(|(index, cell)| {
            let separator = (index > 0).then(|| Span::raw("\t"));
            separator.into_iter().chain(cell.spans.clone())
        })
        .collect()
}
/// 每个cell的映射指向同一逻辑row的不同源字节区间。
fn mapped_cell(
    cell: &Line<'static>,
    source: usize,
    offset: usize,
) -> Line<'static> {
    let mut line = cell.clone();
    let bytes = cell
        .spans
        .iter()
        .map(|span| span.content.len())
        .sum::<usize>();
    line.source_map = Some(SourceMap {
        line: source,
        ranges: if bytes == 0 {
            vec![]
        } else {
            vec![(0..bytes, offset..offset + bytes)]
        },
    });
    line
}
fn cell_rows(
    cells: &[Line<'static>],
    widths: &[usize],
    heading: bool,
    source: usize,
) -> Vec<Vec<Line<'static>>> {
    let mut offset = 0;
    cells
        .iter()
        .zip(widths)
        .map(|(cell, width)| {
            let line = mapped_cell(cell, source, offset);
            offset +=
                cell.spans.iter().map(|s| s.content.len()).sum::<usize>() + 1;
            let style = if heading {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            selection::card_rows(&line, *width, *width, 0, &style)
        })
        .collect()
}
fn row(
    cells: &[Line<'static>],
    widths: &[usize],
    heading: bool,
    source: usize,
) -> Vec<Line<'static>> {
    let wrapped = cell_rows(cells, widths, heading, source);
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    (0..height)
        .map(|index| {
            let mut spans = Vec::new();
            let mut map = SourceMap {
                line: source,
                ranges: vec![],
            };
            let mut bytes = 0;
            for (column, width) in widths.iter().enumerate() {
                if column > 0 {
                    let separator = " │ ";
                    spans.push(Span::styled(
                        separator,
                        Style::group("ui.muted"),
                    ));
                    bytes += separator.len();
                }
                let cell = wrapped.get(column).and_then(|rows| rows.get(index));
                if let Some(cell) = cell {
                    append_mapped(&mut spans, &mut map, &mut bytes, cell);
                } else {
                    spans.push(Span::raw(" ".repeat(*width)));
                    bytes += width;
                }
            }
            let mut line = Line::from(spans);
            line.source_map = Some(map);
            line
        })
        .collect()
}
fn append_mapped(
    spans: &mut Vec<Span<'static>>,
    map: &mut SourceMap,
    offset: &mut usize,
    line: &Line<'static>,
) {
    if let Some(source) = &line.source_map {
        map.ranges
            .extend(source.ranges.iter().map(|(display, source)| {
                (
                    display.start + *offset..display.end + *offset,
                    source.clone(),
                )
            }));
    }
    *offset += line.spans.iter().map(|s| s.content.len()).sum::<usize>();
    spans.extend(line.spans.clone());
}
fn fields(
    table: &NativeTable,
    width: usize,
    first: usize,
) -> Vec<Line<'static>> {
    let mut output = Vec::new();
    if table.rows.is_empty() {
        let widths = vec![width; table.headings.len()];
        return cell_rows(&table.headings, &widths, true, first)
            .into_iter()
            .flatten()
            .collect();
    }
    for (index, cells) in table.rows.iter().enumerate() {
        let source = first + index + 1;
        let mut offset = 0;
        for (column, heading) in table.headings.iter().enumerate() {
            let cell = cells.get(column).cloned().unwrap_or_default();
            let mut spans = heading.spans.clone();
            spans.push(Span::raw(": "));
            let label_bytes =
                spans.iter().map(|s| s.content.len()).sum::<usize>();
            let mut field = mapped_cell(&cell, source, offset);
            offset +=
                cell.spans.iter().map(|s| s.content.len()).sum::<usize>() + 1;
            for (display, _) in &mut field.source_map.as_mut().unwrap().ranges {
                display.start += label_bytes;
                display.end += label_bytes;
            }
            spans.extend(field.spans);
            field.spans = spans;
            output.extend(selection::card_rows(
                &field,
                width,
                width,
                0,
                &Style::default(),
            ));
        }
    }
    output
}

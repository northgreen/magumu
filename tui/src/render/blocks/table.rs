//! 表格只在宽度相关布局任务中折行；窄视口改为字段列表，任何列都不能被静默裁掉
use super::*;
use crate::components::document::NativeTable;
use ratatui::style::{Color, Modifier};

pub(super) fn layout(table: &NativeTable, width: usize) -> Vec<Line<'static>> {
    let columns = table.headings.len();
    if columns == 0 {
        return vec![];
    }
    if width < columns * 3 + 3 * columns.saturating_sub(1) {
        return fields(table, width.max(1));
    }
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
    let mut output = row(&table.headings, &widths, true);
    output.push(Line::styled(
        widths
            .iter()
            .map(|width| "─".repeat(*width))
            .collect::<Vec<_>>()
            .join("─┼─"),
        Style::default().fg(Color::DarkGray),
    ));
    for cells in &table.rows {
        output.extend(row(cells, &widths, false));
    }
    output
}
fn row(cells: &[Line<'static>], widths: &[usize], heading: bool) -> Vec<Line<'static>> {
    let wrapped = cells
        .iter()
        .zip(widths)
        .map(|(cell, width)| wrap_card_line(cell, *width))
        .collect::<Vec<_>>();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    (0..height)
        .map(|index| {
            let mut spans = Vec::new();
            for (column, width) in widths.iter().enumerate() {
                if column > 0 {
                    spans.push(Span::styled(" │ ", Style::default().fg(Color::DarkGray)));
                }
                let content = wrapped
                    .get(column)
                    .and_then(|rows| rows.get(index))
                    .cloned()
                    .unwrap_or_default();
                let style = if heading {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let cell = pad_row(
                    content,
                    *width,
                    0,
                    style,
                    cells.get(column).and_then(|cell| cell.alignment),
                );
                spans.extend(cell.spans);
            }
            Line::from(spans)
        })
        .collect()
}
fn fields(table: &NativeTable, width: usize) -> Vec<Line<'static>> {
    let mut output = Vec::new();
    for (index, cells) in table.rows.iter().enumerate() {
        if index > 0 {
            output.push(Line::default());
        }
        for (column, heading) in table.headings.iter().enumerate() {
            let mut spans = heading.spans.clone();
            spans.push(Span::raw(": "));
            if let Some(cell) = cells.get(column) {
                spans.extend(cell.spans.clone());
            }
            output.extend(
                wrap_card_line(&Line::from(spans), width)
                    .into_iter()
                    .map(Line::from),
            );
        }
    }
    if table.rows.is_empty() {
        for heading in &table.headings {
            output.extend(wrap_card_line(heading, width).into_iter().map(Line::from));
        }
    }
    output
}

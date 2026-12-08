//! 用量条以可用输入预算为整条宽度；组成只占已用区，余量保留独立轨道。
use crate::{
    context_status::ContextStatus,
    scene::text::{Span, Style},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// 中线字符保留单元格上下背景，标签覆盖在轨道内，不另占状态字段。
pub(super) fn spans(
    status: &ContextStatus,
    width: usize,
) -> Vec<Span<'static>> {
    let filled = filled_cells(status, width);
    let mut groups = Vec::with_capacity(width);
    for (part, cells) in status.parts.iter().zip(status.bar_cells(filled)) {
        groups.extend(std::iter::repeat_n(part.group(), cells));
    }
    // 未知分项仍显示总体占用；不把整条色彩归一为输入内部组成。
    groups.resize(filled, "ui.accent");
    groups.resize(width, "ui.muted");
    if status.used > status.input_budget && status.input_budget > 0 {
        groups.fill("diagnostic.error");
    }
    let mut cells = (0..width)
        .map(|column| if column < filled { "▬" } else { "┄" }.to_owned())
        .collect::<Vec<_>>();
    let (used, remaining) = labels(status, width);
    // 数值与轨道的交界留白，不能只在整条外侧加边距。
    let used = format!("{used} ");
    let remaining = format!(" {remaining}");
    overlay(&mut cells, 0, &used);
    let right = width.saturating_sub(remaining.width());
    if right > used.width() {
        overlay(&mut cells, right, &remaining);
    }
    cells
        .into_iter()
        .zip(groups)
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, group)| Span::styled(text, Style::group(group)))
        .collect()
}

fn filled_cells(status: &ContextStatus, width: usize) -> usize {
    if status.input_budget == 0 {
        return 0;
    }
    let used = status.used.min(status.input_budget);
    (u128::from(used) * width as u128 / u128::from(status.input_budget))
        as usize
}

/// 百分比的分母是输入预算；超额单独标出，不能让余量下溢。
fn labels(status: &ContextStatus, width: usize) -> (String, String) {
    if status.input_budget == 0 {
        return ("?%".into(), "余量未知".into());
    }
    let used = status.used as f64 * 100.0 / status.input_budget as f64;
    let remaining = status.input_budget.saturating_sub(status.used);
    let percent = remaining as f64 * 100.0 / status.input_budget as f64;
    let left = format!("{used:.1}%");
    let right = if status.used > status.input_budget {
        format!("余0 · 超出{}", status.used - status.input_budget)
    } else if width >= 36 {
        format!("余{remaining} ({percent:.1}%)")
    } else {
        format!("余{percent:.1}%")
    };
    (left, right)
}

/// 仅覆盖完整显示单元；宽字的续列置空，输出宽度仍与轨道一致。
fn overlay(cells: &mut [String], start: usize, label: &str) {
    let mut column = start;
    for character in label.chars() {
        let width = character.width().unwrap_or(0);
        if width == 0 || column + width > cells.len() {
            break;
        }
        cells[column] = character.to_string();
        for continuation in &mut cells[column + 1..column + width] {
            continuation.clear();
        }
        column += width;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_status::ContextPart;

    fn sample(used: u64) -> ContextStatus {
        ContextStatus {
            agent: 1,
            revision: 0,
            source: crate::ContextOrigin::Candidate,
            used,
            capacity: 1200,
            input_budget: 1000,
            output_reserve: 200,
            parts: vec![ContextPart {
                name: "System".into(),
                tokens: used,
            }],
        }
    }

    #[test]
    fn track_includes_remaining_capacity_and_embedded_labels() {
        let status = sample(194);
        assert_eq!(filled_cells(&status, 48), 9);
        let text = spans(&status, 48)
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert_eq!(text.width(), 48);
        assert!(text.contains("19.4%"));
        assert!(text.contains("余806 (80.6%)"));
        assert!(text.starts_with("19.4% "));
        assert!(text.ends_with(" 余806 (80.6%)"));
        assert!(text.contains('▬') && text.contains('┄'));
        assert!(!text.contains('▁'));
        assert!(!text.contains("已用") && !text.contains("tokens"));
    }

    #[test]
    fn empty_full_unknown_and_over_budget_keep_fixed_width() {
        for used in [0, 1000, 1067] {
            let mut status = sample(used);
            for budget in [0, 1000] {
                status.input_budget = budget;
                for width in [24, 36, 48] {
                    let text = spans(&status, width)
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>();
                    assert_eq!(text.width(), width);
                }
            }
        }
        let text = spans(&sample(1067), 48)
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(text.contains("106.7%") && text.contains("余0"));
        assert!(text.contains("超出67"));
    }
}

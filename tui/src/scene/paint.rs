//! 单元格生成只读取布局与已解析主题；不解析内容、不修改树、不调用任何组件
use super::{
    Content, NodeId, Tree,
    highlight::ResolvedTheme,
    invalid,
    layout::{Layout, Region},
};
use magumu_orchestration::Result;
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[cfg(test)]
#[path = "paint_tests.rs"]
mod tests;

/// 复制成功帧时重新按当前正文裁剪；缩放等待中的旧帧也只能写完整字素。
pub(crate) fn copy_cells(source: &Buffer, target: &mut Buffer, clip: Rect) {
    let area = source.area.intersection(clip).intersection(target.area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let cell = &source[(x, y)];
            if usize::from(x) + cell.symbol().width()
                <= usize::from(area.right())
            {
                target[(x, y)] = cell.clone();
            }
        }
    }
}
/// 主题可合法不赋背景色。此时某些VT不会在宽字缩为窄字时自动清掉原占位格，
/// 而终端diff会把未变的空格省略；只强制更新这些受影响的格子，不重画整行
pub(crate) fn preserve_wide_transitions(previous: &Buffer, next: &mut Buffer) {
    use ratatui::buffer::{CellDiffOption, CellWidth};
    use std::num::NonZeroU16;
    let area = previous.area.intersection(next.area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let old_width = previous[(x, y)].cell_width();
            let new_width = next[(x, y)].cell_width();
            if old_width <= new_width {
                continue;
            }
            for trailing in x.saturating_add(new_width)
                ..x.saturating_add(old_width).min(area.right())
            {
                let cell = &mut next[(trailing, y)];
                // 缓存会跨帧复制此格：AlwaysUpdate 会让相同画面持续写终端。
                // 固定其真实宽度同样产生一次差异；后续相同缓存的 diff 为空。
                let width = NonZeroU16::new(cell.cell_width().max(1)).unwrap();
                cell.set_diff_option(CellDiffOption::ForcedWidth(width));
            }
        }
    }
}
/// 返回主题未赋值的高亮组，调用者可将它们发布到诊断视图，不在每帧重复写日志
///
/// tree与layout须属于同一场景身份和revision，否则在写单元格前返回InvalidOutput。
/// 输出限制在layout.area、节点clip及buffer.area交集，坐标单位为终端单元格
pub fn paint(
    tree: &Tree,
    layout: &Layout,
    theme: &ResolvedTheme,
    buffer: &mut Buffer,
) -> Result<Vec<String>> {
    super::statistics::paint();
    if tree.revision() != layout.revision
        || !std::sync::Arc::ptr_eq(&tree.identity, &layout.scene)
    {
        return Err(invalid("显示树与布局版本不一致"));
    }
    fill(
        buffer,
        layout.area.intersection(buffer.area),
        Style::default(),
    );
    let mut styles = BTreeMap::<NodeId, Style>::new();
    let mut missing = std::collections::BTreeSet::new();
    for placement in &layout.placements {
        let node = tree
            .node(placement.node)
            .ok_or_else(|| invalid("绘制节点不存在"))?;
        let parent = placement
            .parent
            .and_then(|id| styles.get(&id).copied())
            .unwrap_or_default();
        let style = if let Some(group) = &node.highlight {
            resolve(theme, group, &mut missing, parent)
        } else {
            parent
        };
        // 只有容器的样式会被后代继承，离屏文本不应扩充每帧的样式索引
        // 高亮诊断仍在裁剪前解析，保持离屏节点的缺失组报告
        if !node.content.children().is_empty() {
            styles.insert(node.id, style);
        }
        let visible = placement
            .region
            .clipped(placement.clip)
            .intersection(buffer.area);
        if visible.is_empty() {
            continue;
        }
        fill(buffer, visible, style);
        match &node.content {
            Content::Text { .. } => {
                let Some(rows) = layout.text.get(&node.id) else {
                    continue;
                };
                let first =
                    (i64::from(visible.y) - placement.region.y).max(0) as usize;
                let end = first
                    .saturating_add(usize::from(visible.height))
                    .min(rows.len());
                if first >= end {
                    continue;
                }
                for (index, row) in rows[first..end].iter().enumerate() {
                    let y = visible.y + index as u16;
                    let mut x = placement.region.x;
                    let inherited = style;
                    for fragment in &row.fragments {
                        let style = fragment
                            .highlight
                            .as_ref()
                            .map_or(style, |group| {
                                resolve(theme, group, &mut missing, style)
                            });
                        let style = fragment.groups.iter().fold(
                            style,
                            |style, group| {
                                resolve(theme, group, &mut missing, style)
                            },
                        );
                        for glyph in fragment.text.graphemes(true) {
                            let width = glyph.width() as i64;
                            if x >= i64::from(visible.x)
                                && x + width <= i64::from(visible.right())
                                && width > 0
                            {
                                buffer[(x as u16, y)]
                                    .set_symbol(glyph)
                                    .set_style(style);
                                // Ratatui重置宽字占位格，必须恢复背景，不能在Box内出现样式孔洞
                                for column in
                                    1..width.min(i64::from(visible.right()) - x)
                                {
                                    buffer[((x + column) as u16, y)].reset();
                                    buffer[((x + column) as u16, y)]
                                        .set_style(inherited);
                                    if let Some(background) = style.bg {
                                        buffer[((x + column) as u16, y)]
                                            .set_bg(background);
                                    }
                                }
                            }
                            x += width;
                        }
                    }
                }
            }
            Content::Box { border: true, .. } => {
                border(buffer, placement.region, visible, style)
            }
            _ => {}
        }
    }
    Ok(missing.into_iter().collect())
}
fn resolve(
    theme: &ResolvedTheme,
    group: &str,
    missing: &mut std::collections::BTreeSet<String>,
    parent: Style,
) -> Style {
    if !theme.assigned(group) {
        missing.insert(group.into());
    }
    parent.patch(theme.style(group))
}
fn fill(buffer: &mut Buffer, area: Rect, style: Style) {
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            buffer[(x, y)].reset();
            buffer[(x, y)].set_style(style);
        }
    }
}
fn border(buffer: &mut Buffer, region: Region, clip: Rect, style: Style) {
    if region.width < 2 || region.height < 2 {
        return;
    }
    let right = region.x + i64::from(region.width) - 1;
    let bottom = region.y + i64::from(region.height) - 1;
    for y in clip.y..clip.bottom() {
        for x in clip.x..clip.right() {
            let (px, py) = (i64::from(x), i64::from(y));
            let symbol = match (
                px == region.x,
                px == right,
                py == region.y,
                py == bottom,
            ) {
                (true, _, true, _) => "┌",
                (_, true, true, _) => "┐",
                (true, _, _, true) => "└",
                (_, true, _, true) => "┘",
                (_, _, true, _) | (_, _, _, true) => "─",
                (true, _, _, _) | (_, true, _, _) => "│",
                _ => continue,
            };
            buffer[(x, y)].set_symbol(symbol).set_style(style);
        }
    }
}

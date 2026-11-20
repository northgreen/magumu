//! 单元格生成只读取布局与已解析主题；不解析内容、不修改树、不调用任何组件
use super::{
    Content, NodeId, Tree,
    highlight::ResolvedTheme,
    invalid,
    layout::{Layout, Region},
};
use next_agent::Result;
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
/// 返回主题未赋值的高亮组，调用者可将它们发布到诊断视图，不在每帧重复写日志
pub fn paint(
    tree: &Tree,
    layout: &Layout,
    theme: &ResolvedTheme,
    buffer: &mut Buffer,
) -> Result<Vec<String>> {
    if tree.revision() != layout.revision || !std::sync::Arc::ptr_eq(&tree.identity, &layout.scene)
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
        styles.insert(node.id, style);
        let visible = placement
            .region
            .clipped(placement.clip)
            .intersection(buffer.area);
        fill(buffer, visible, style);
        match &node.content {
            Content::Text { .. } => {
                let Some(rows) = layout.text.get(&node.id) else {
                    continue;
                };
                let first = (i64::from(visible.y) - placement.region.y).max(0) as usize;
                let end = first
                    .saturating_add(usize::from(visible.height))
                    .min(rows.len());
                if first >= end {
                    continue;
                }
                for (index, row) in rows[first..end].iter().enumerate() {
                    let y = visible.y + index as u16;
                    let mut x = placement.region.x;
                    for fragment in &row.fragments {
                        let style = fragment
                            .highlight
                            .as_ref()
                            .map_or(style, |group| resolve(theme, group, &mut missing, style));
                        for glyph in fragment.text.graphemes(true) {
                            let width = glyph.width() as i64;
                            if x >= i64::from(visible.x)
                                && x + width <= i64::from(visible.right())
                                && width > 0
                            {
                                buffer.set_stringn(x as u16, y, glyph, width as usize, style);
                                // Ratatui重置宽字占位格，必须恢复背景，不能在Box内出现样式孔洞
                                for column in 1..width {
                                    buffer[((x + column) as u16, y)].set_style(style);
                                }
                            }
                            x += width;
                        }
                    }
                }
            }
            Content::Box { border: true, .. } => border(buffer, placement.region, visible, style),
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
            let symbol = match (px == region.x, px == right, py == region.y, py == bottom) {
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

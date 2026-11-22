//! 内置历史以有界源行范围交付；宿主保留原块边界作为Window的稳定锚点
//!
//! 这条通道只供一次性NativeSlot使用。普通Document（包括扩展）仍是独立的
//! 8MiB载荷。范围不是Document.pages：后者会改变用户可见的分页交互
use super::*;
use crate::render::content::Projection;
const RANGE_BYTES: usize = 524_288;
const RANGE_LINES: usize = 1024;

impl NativeDocument {
    pub(crate) fn capture_history(mut projection: Projection) -> Result<Self> {
        if !projection.lines.is_empty()
            || !projection.items.is_empty()
            || !projection.pages.is_empty()
        {
            return Self::capture(projection);
        }
        for block in &mut projection.blocks {
            if block.depth() > 8 || !block.valid_shape() {
                return Err(Error::InvalidOutput("历史块结构或嵌套无效".into()));
            }
            validate_block_ranges(block)?;
            // 保留原始Arc及块边界，不把范围边界变成卡片padding或屏幕空行
            block.sanitize();
        }
        Ok(Self {
            blocks: projection.blocks,
            lines: vec![],
            items: vec![],
            pages: vec![],
        })
    }
}
fn validate_block_ranges(block: &NativeBlock) -> Result<()> {
    // 卡片元数据独立校验一次，子块按原顺序递归；不能深clone整棵历史树
    let metadata = NativeBlock {
        card: block.card.clone(),
        tool: block.tool.clone(),
        ..Default::default()
    };
    capture_range(vec![metadata])?;
    validate_lines(block.lines.iter())?;
    if let Some(table) = &block.table {
        validate_lines(table.headings.iter().chain(table.rows.iter().flatten()))?;
    }
    for child in block.children.iter() {
        validate_block_ranges(child)?;
    }
    Ok(())
}
/// 范围先按精确编码成本分组，再复制该范围进入原有严格校验，峰值不依赖历史长度
fn validate_lines<'a>(lines: impl Iterator<Item = &'a Line<'static>>) -> Result<()> {
    let mut page = Vec::new();
    let mut bytes = 128;
    for line in lines {
        let cost = sizing::line_size(line) + 1;
        if !page.is_empty() && (bytes + cost > RANGE_BYTES || page.len() >= RANGE_LINES) {
            capture_lines(std::mem::take(&mut page))?;
            bytes = 128;
        }
        // 无法分页的单行仍返回明确容量错误；绝不静默裁剪正文
        if cost + 128 > 8_388_608 {
            return Err(Error::InvalidOutput(
                "历史单行超过8MiB；原文仍保存在会话记录中".into(),
            ));
        }
        bytes += cost;
        page.push(line.clone());
    }
    if !page.is_empty() {
        capture_lines(page)?;
    }
    Ok(())
}
fn capture_lines(lines: Vec<Line<'static>>) -> Result<()> {
    capture_range(vec![NativeBlock {
        lines: lines.into(),
        ..Default::default()
    }])
}
fn capture_range(blocks: Vec<NativeBlock>) -> Result<()> {
    NativeDocument::capture(Projection {
        blocks,
        lines: vec![],
        items: vec![],
        pages: vec![],
    })
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn history(count: usize) -> Projection {
        Projection {
            blocks: vec![NativeBlock {
                lines: (0..count)
                    .map(|index| {
                        Line::styled(
                            format!("HISTORY_{index:05} 中文完整正文"),
                            Style::group("ui.text"),
                        )
                    })
                    .collect::<Vec<_>>()
                    .into(),
                ..Default::default()
            }],
            lines: vec![],
            items: vec![],
            pages: vec![],
        }
    }
    #[test]
    fn history_exceeds_old_payload_and_line_limits_without_losing_anchors() {
        let projection = history(80_000);
        let lines = projection.blocks[0].lines.clone();
        let encoded = sizing::projection_size(&projection);
        assert!(encoded > 8_388_608);
        assert!(NativeDocument::capture(history(40_800)).is_err());
        let result = NativeDocument::capture_history(projection).unwrap();
        assert!(std::sync::Arc::ptr_eq(&lines, &result.blocks[0].lines));
        assert_eq!(result.blocks[0].lines.len(), 80_000);
        assert_eq!(
            result.blocks[0].lines[79_999].to_string(),
            "HISTORY_79999 中文完整正文"
        );
        eprintln!(
            "history lines=80000 original_encoded_bytes={encoded} range_target={RANGE_BYTES}"
        );
    }
    #[test]
    fn indivisible_error_does_not_poison_later_history() {
        let mut projection = history(1);
        projection.blocks[0].lines = vec![Line::raw("a".repeat(8_388_608))].into();
        assert!(matches!(
            NativeDocument::capture_history(projection),
            Err(Error::InvalidOutput(_))
        ));
        assert!(NativeDocument::capture_history(history(100)).is_ok());
    }
}

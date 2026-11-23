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
/// 原生行的样式和对齐已由类型保证；借用原行计数，不能为校验复制整份历史。
/// 范围只记录行数和精确编码成本，字符清理由原块统一完成一次。
fn validate_lines<'a>(lines: impl Iterator<Item = &'a Line<'static>>) -> Result<()> {
    let overhead = sizing::projection_size(&Projection {
        blocks: vec![NativeBlock::default()],
        lines: vec![],
        items: vec![],
        pages: vec![],
    });
    let mut count = 0;
    let mut bytes = overhead;
    for line in lines {
        let cost = sizing::line_size(line);
        // 无法分页的单行仍返回明确容量错误；绝不静默裁剪正文
        if cost + overhead > 8_388_608 {
            return Err(Error::InvalidOutput(
                "历史单行超过8MiB；原文仍保存在会话记录中".into(),
            ));
        }
        if count > 0 && (bytes + 1 + cost > RANGE_BYTES || count >= RANGE_LINES) {
            count = 0;
            bytes = overhead;
        }
        bytes += cost + usize::from(count > 0);
        count += 1;
    }
    Ok(())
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
        let started = std::time::Instant::now();
        let result = NativeDocument::capture_history(projection).unwrap();
        let elapsed = started.elapsed();
        assert!(std::sync::Arc::ptr_eq(&lines, &result.blocks[0].lines));
        assert_eq!(result.blocks[0].lines.len(), 80_000);
        assert_eq!(
            result.blocks[0].lines[79_999].to_string(),
            "HISTORY_79999 中文完整正文"
        );
        eprintln!(
            "history lines=80000 original_encoded_bytes={encoded} \
             range_target={RANGE_BYTES} capture_ms={}",
            elapsed.as_millis()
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
    #[test]
    fn borrowed_ranges_keep_native_cleaning_styles_and_alignment() {
        let mut projection = history(RANGE_LINES * 2 + 1);
        let lines = std::sync::Arc::make_mut(&mut projection.blocks[0].lines);
        // 控制字符恰在第二个范围起点，不能因避免复制而遗漏清理。
        lines[RANGE_LINES] = Line::from(vec![Span::styled(
            "中文\"\\\t\n\u{1b}[31m正文",
            Style::group("ui.text"),
        )])
        .alignment(Alignment::Right);
        let expected = NativeDocument::capture(Projection {
            blocks: projection.blocks.clone(),
            lines: vec![],
            items: vec![],
            pages: vec![],
        })
        .unwrap();
        let actual = NativeDocument::capture_history(projection).unwrap();
        assert_eq!(actual.blocks, expected.blocks);
        assert_eq!(actual.blocks[0].lines.len(), RANGE_LINES * 2 + 1);
        assert_eq!(
            actual.blocks[0].lines[RANGE_LINES].alignment,
            Some(Alignment::Right)
        );
        assert!(
            !actual.blocks[0].lines[RANGE_LINES]
                .to_string()
                .contains('\u{1b}')
        );
    }
}

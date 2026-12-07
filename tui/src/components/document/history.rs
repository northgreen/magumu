//! 内置历史以有界源行范围交付；宿主保留原块边界作为Window的稳定锚点
//!
//! 这条通道只供一次性NativeSlot使用。普通Document（包括扩展）仍是独立的
//! 8MiB载荷。范围不是Document.pages：后者会改变用户可见的分页交互
use super::*;
use crate::render::content::Projection;
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};
use tokio_util::sync::CancellationToken;

const CACHE_BYTES: usize = 32 * 1024 * 1024;
mod checked_block;
use checked_block::CheckedBlock;

/// 只签发给实际检查过的不可变行来源；Weak防止地址复用或写时修改冒充命中。
#[derive(Default)]
pub(crate) struct HistoryCache {
    entries: BTreeMap<usize, CheckedLines>,
    partials: BTreeMap<usize, CheckedPrefix>,
    blocks: BTreeMap<usize, CheckedBlock>,
    checked_blocks: u64,
    reused_blocks: u64,
    #[cfg(test)]
    after_checked: Option<fn(usize, &CancellationToken)>,
    retained_bytes: usize,
    checked_lines: u64,
    reused_lines: u64,
}
struct CheckedLines {
    source: Weak<Vec<Line<'static>>>,
    cleaned: Weak<Vec<Line<'static>>>,
    // 只有确实清理出新来源时持强引用；普通命中不能让过期源自我保活。
    _sanitized: Option<Arc<Vec<Line<'static>>>>,
    bytes: usize,
}
struct CheckedPrefix {
    source: Weak<Vec<Line<'static>>>,
    checked: usize,
    bytes: usize,
}
impl HistoryCache {
    pub(crate) fn capture(
        &mut self,
        mut projection: Projection,
        cancel: &CancellationToken,
    ) -> Result<NativeDocument> {
        check_cancel(cancel)?;
        if !projection.lines.is_empty()
            || !projection.items.is_empty()
            || !projection.pages.is_empty()
        {
            return NativeDocument::capture(projection);
        }
        self.entries
            .retain(|_, entry| entry.source.strong_count() > 0);
        self.partials
            .retain(|_, entry| entry.source.strong_count() > 0);
        self.blocks.retain(|_, entry| entry.alive());
        self.retained_bytes = self.blocks.values().map(|e| e.bytes).sum();
        self.retained_bytes +=
            self.entries.values().map(|e| e.bytes).sum::<usize>();
        self.retained_bytes +=
            self.partials.values().map(|e| e.bytes).sum::<usize>();
        for block in &mut projection.blocks {
            self.block(block, 1, cancel)?;
        }
        tracing::debug!(
            target: "magumu_perf",
            checked_blocks = self.checked_blocks,
            reused_blocks = self.reused_blocks,
            checked_lines = self.checked_lines,
            reused_lines = self.reused_lines,
            retained_bytes = self.retained_bytes,
            entries = self.entries.len(),
            "history_check"
        );
        check_cancel(cancel)?;
        Ok(NativeDocument {
            blocks: projection.blocks,
            lines: vec![],
            items: vec![],
            pages: vec![],
        })
    }
    fn block(
        &mut self,
        block: &mut NativeBlock,
        depth: usize,
        cancel: &CancellationToken,
    ) -> Result<()> {
        check_cancel(cancel)?;
        let key = Arc::as_ptr(&block.lines) as usize;
        if let Some(entry) = self.blocks.get(&key)
            && entry.reuse(block, depth)
        {
            self.reused_blocks += 1;
            self.reused_lines += block.lines.len() as u64;
            return Ok(());
        }
        if let Some(entry) = self.blocks.remove(&key) {
            self.retained_bytes -= entry.bytes;
        }
        let original = block.clone();
        self.checked_blocks += 1;
        if depth > 8 || !block.valid_shape() {
            return Err(Error::InvalidOutput("历史块结构或嵌套无效".into()));
        }
        capture_range(vec![NativeBlock {
            card: block.card.clone(),
            tool: block.tool.clone(),
            ..Default::default()
        }])?;
        block.lines = self.lines(&block.lines, cancel)?;
        if let Some(table) = &mut block.table {
            validate_lines(
                table.headings.iter().chain(table.rows.iter().flatten()),
            )?;
            check_cancel(cancel)?;
            let mut wrapper = NativeBlock {
                table: Some(table.clone()),
                ..Default::default()
            };
            wrapper.sanitize();
            *table = wrapper.table.expect("table retained");
        }
        if !block.children.is_empty() {
            for child in Arc::make_mut(&mut block.children) {
                self.block(child, depth + 1, cancel)?;
            }
            // Checks preserve the original immutable identity when unchanged.
            if block.children.iter().zip(original.children.iter()).all(
                |(a, b)| {
                    Arc::ptr_eq(&a.lines, &b.lines)
                        && Arc::ptr_eq(&a.children, &b.children)
                        && match (&a.table, &b.table) {
                            (None, None) => true,
                            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                            _ => false,
                        }
                },
            ) {
                block.children = original.children.clone();
            }
        }
        let metadata = Projection {
            blocks: vec![NativeBlock {
                card: block.card.clone(),
                tool: block.tool.clone(),
                image: block.image.clone(),
                table: block.table.clone(),
                ..Default::default()
            }],
            lines: vec![],
            items: vec![],
            pages: vec![],
        };
        let bytes = sizing::projection_size(&metadata)
            + std::mem::size_of::<CheckedBlock>();
        if self.reserve(bytes) {
            self.blocks
                .insert(key, CheckedBlock::new(&original, block, depth, bytes));
        }
        Ok(())
    }
    fn lines(
        &mut self,
        source: &Arc<Vec<Line<'static>>>,
        cancel: &CancellationToken,
    ) -> Result<Arc<Vec<Line<'static>>>> {
        let key = Arc::as_ptr(source) as usize;
        if let Some(entry) = self.entries.get(&key)
            && entry
                .source
                .upgrade()
                .is_some_and(|s| Arc::ptr_eq(&s, source))
            && let Some(cleaned) = entry.cleaned.upgrade()
        {
            self.reused_lines += source.len() as u64;
            return Ok(cleaned);
        }
        if let Some(entry) = self.entries.remove(&key) {
            self.retained_bytes -= entry.bytes;
        }
        let prefix = self.partials.remove(&key);
        if let Some(entry) = &prefix {
            self.retained_bytes -= entry.bytes;
        }
        let prefix = prefix.filter(|entry| {
            entry
                .source
                .upgrade()
                .is_some_and(|s| Arc::ptr_eq(&s, source))
        });
        let overhead = range_overhead();
        let mut clean_prefix = prefix.as_ref().map_or(0, |p| p.checked);
        let mut bytes = prefix.as_ref().map_or(overhead, |p| p.bytes);
        let mut clean_bytes = bytes;
        let mut validated = 0;
        self.reused_lines += clean_prefix as u64;
        let start = clean_prefix;
        let mut cleaned: Option<Vec<Line<'static>>> = None;
        let result = (|| -> Result<()> {
            for (index, line) in source.iter().enumerate().skip(start) {
                check_cancel(cancel)?;
                let cost = sizing::line_size_cancelled(line, cancel)?;
                if cost + overhead > 8_388_608 {
                    return Err(Error::InvalidOutput(
                        "历史单行超过8MiB；原文仍保存在会话记录中".into(),
                    ));
                }
                bytes = bytes.saturating_add(cost + 1);
                let needs_cleaning = line_needs_cleaning(line, cancel)?;
                validated += 1;
                if cleaned.is_none() && !needs_cleaning {
                    clean_prefix = index + 1;
                    clean_bytes = bytes;
                }
                #[cfg(test)]
                if let Some(after_checked) = self.after_checked {
                    after_checked(index + 1, cancel);
                }
                if needs_cleaning && cleaned.is_none() {
                    let mut copy = Vec::with_capacity(source.len());
                    // 只复制已经受检的前缀；未来尾部尚未通过单行预算。
                    for previous in &source[..index] {
                        check_cancel(cancel)?;
                        copy.push(previous.clone());
                    }
                    cleaned = Some(copy);
                }
                if let Some(output) = &mut cleaned {
                    let mut line = line.clone();
                    if needs_cleaning {
                        for span in &mut line.spans {
                            span.content =
                                safe_cancelled(&span.content, cancel)?.into();
                        }
                    }
                    output.push(line);
                }
            }
            check_cancel(cancel)
        })();
        self.checked_lines += validated;
        if let Err(error) = result {
            if matches!(error, Error::Cancelled)
                && clean_prefix > 0
                && self.reserve(clean_bytes)
            {
                self.partials.insert(
                    key,
                    CheckedPrefix {
                        source: Arc::downgrade(source),
                        checked: clean_prefix,
                        bytes: clean_bytes,
                    },
                );
            }
            return Err(error);
        }
        let cleaned = cleaned.map_or_else(|| source.clone(), Arc::new);
        if self.reserve(bytes) {
            self.entries.insert(
                key,
                CheckedLines {
                    source: Arc::downgrade(source),
                    cleaned: Arc::downgrade(&cleaned),
                    _sanitized: (!Arc::ptr_eq(source, &cleaned))
                        .then(|| cleaned.clone()),
                    bytes,
                },
            );
        }
        Ok(cleaned)
    }
    /// 两类缓存共享容量；驱逐只改变下一次校验的复用率。
    fn reserve(&mut self, bytes: usize) -> bool {
        if bytes > CACHE_BYTES {
            return false;
        }
        if self.retained_bytes + bytes > CACHE_BYTES
            || self.entries.len() + self.partials.len() + self.blocks.len()
                >= 4096
        {
            self.entries.clear();
            self.partials.clear();
            self.blocks.clear();
            self.retained_bytes = 0;
        }
        self.retained_bytes += bytes;
        true
    }
}
fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
fn line_needs_cleaning(
    line: &Line<'_>,
    cancel: &CancellationToken,
) -> Result<bool> {
    for span in &line.spans {
        for (index, c) in span.content.chars().enumerate() {
            if index % 4096 == 0 {
                check_cancel(cancel)?;
            }
            if c.is_control() && c != '\n' && c != '\t' {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
fn safe_cancelled(text: &str, cancel: &CancellationToken) -> Result<String> {
    let mut output = String::with_capacity(text.len());
    for (index, c) in text.chars().enumerate() {
        if index % 4096 == 0 {
            check_cancel(cancel)?;
        }
        output.push(if c.is_control() && c != '\n' && c != '\t' {
            '�'
        } else {
            c
        });
    }
    Ok(output)
}
fn range_overhead() -> usize {
    sizing::projection_size(&Projection {
        blocks: vec![NativeBlock::default()],
        lines: vec![],
        items: vec![],
        pages: vec![],
    })
}

#[cfg(test)]
#[path = "history_cache_tests.rs"]
mod cache_tests;
const RANGE_BYTES: usize = 524_288;
const RANGE_LINES: usize = 1024;

#[cfg(test)]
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
                return Err(Error::InvalidOutput(
                    "历史块结构或嵌套无效".into(),
                ));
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
#[cfg(test)]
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
        validate_lines(
            table.headings.iter().chain(table.rows.iter().flatten()),
        )?;
    }
    for child in block.children.iter() {
        validate_block_ranges(child)?;
    }
    Ok(())
}
/// 原生行的样式和对齐已由类型保证；借用原行计数，不能为校验复制整份历史。
/// 范围只记录行数和精确编码成本，字符清理由原块统一完成一次。
fn validate_lines<'a>(
    lines: impl Iterator<Item = &'a Line<'static>>,
) -> Result<()> {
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
        if count > 0 && (bytes + 1 + cost > RANGE_BYTES || count >= RANGE_LINES)
        {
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
        projection.blocks[0].lines =
            vec![Line::raw("a".repeat(8_388_608))].into();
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

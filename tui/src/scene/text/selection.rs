//! 语义行的来源标签；只存坐标，原始正文由现有块与Markdown缓存共享。
use std::{ops::Range, sync::Arc};
/// 缓存原逻辑行的前缀摘要，检测选区中段删除或改写；不分配正文副本。
pub(crate) fn prefix_hash(previous: u64, line: &super::Line<'_>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    previous.hash(&mut hasher);
    for span in &line.spans {
        span.content.hash(&mut hasher);
    }
    if let Some(raw) = &line.raw_source {
        raw.text[raw.range.clone()].hash(&mut hasher);
    }
    hasher.finish()
}
/// 块布局产生的显示字节到原逻辑行字节的投影。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceMap {
    /// 原逻辑行索引；不是折行后的行号。
    pub line: usize,
    /// 显示范围及源范围；装饰与padding没有条目。
    pub ranges: Vec<(Range<usize>, Range<usize>)>,
}
impl SourceMap {
    /// 显示字节命中源字素；未映射装饰返回None。
    pub fn point(&self, byte: usize) -> Option<(usize, usize)> {
        let index = self.ranges.partition_point(|(range, _)| range.end <= byte);
        let (display, source) = self.ranges.get(index)?;
        if !display.contains(&byte) {
            return None;
        }
        let relative = if display.len() == source.len() {
            byte - display.start
        } else {
            0
        };
        Some((self.line, source.start + relative))
    }
    /// 单调遍历显示字节时复用范围游标，避免每个字素从头扫描。
    pub fn cursor(&self) -> SourceCursor<'_> {
        SourceCursor {
            map: self,
            index: 0,
        }
    }
}
/// 显示范围递增的来源游标；映射含tab展开及超宽占位符。
pub struct SourceCursor<'a> {
    map: &'a SourceMap,
    index: usize,
}
impl SourceCursor<'_> {
    /// 映射一个完整显示字素；调用范围须按显示位置递增。
    pub fn map_range(&mut self, bytes: &Range<usize>) -> Option<Range<usize>> {
        while self
            .map
            .ranges
            .get(self.index)
            .is_some_and(|(display, _)| display.end <= bytes.start)
        {
            self.index += 1;
        }
        let (display, source) = self.map.ranges.get(self.index)?;
        if !display.contains(&bytes.start) {
            return None;
        }
        if display.len() != source.len() {
            return Some(source.clone());
        }
        let start = source.start + bytes.start - display.start;
        let end = source.start + bytes.end.min(display.end) - display.start;
        Some(start..end)
    }
}
/// Markdown源文的共享范围；跨行复制只读取选中行所属的范围。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawSource {
    /// 与解析结果同寿命的不可变原文。
    pub text: Arc<str>,
    /// 完整逻辑源行；含Markdown标记，不含布局装饰。
    pub range: Range<usize>,
}

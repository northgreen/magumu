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
        let (display, source) = self
            .ranges
            .iter()
            .find(|(display, _)| display.contains(&byte))?;
        let relative = if display.len() == source.len() {
            byte - display.start
        } else {
            0
        };
        Some((self.line, source.start + relative))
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

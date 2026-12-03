//! 文本流只计算字素、折行和高亮组引用，绝不把主题颜色烘焙进布局缓存
use super::{Content, Node, Overflow, invalid};
use magumu_orchestration::Result;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
#[derive(Clone, Debug, PartialEq, Eq)]
/// 排版后的连续样式片段，不持颜色或终端状态
pub struct Fragment {
    /// 可见字素文本
    pub text: String,
    /// 基础语义组
    pub highlight: Option<String>,
    /// 按序叠加的语义组
    pub groups: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
/// 一条排版屏幕行，保留逻辑源行索引供滚动锚点回溯
pub struct TextRow {
    /// 可见字素到Text节点UTF-8范围的映射；tab展开格共享同一范围。
    pub sources: Vec<SourceCell>,
    /// 有序可见片段
    pub fragments: Vec<Fragment>,
    /// 终端单元格宽度，不是字符或字节数
    pub width: u16,
    /// 零起点逻辑源行索引，折行后的多行可共享此索引
    pub source_line: usize,
}
/// 一组完整字素占用的终端列及其原始字节范围。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceCell {
    /// 当前屏幕行内的起始列。
    pub column: u16,
    /// 占用终端列数。
    pub width: u16,
    /// 原Text节点中的UTF-8字节范围。
    pub bytes: std::ops::Range<usize>,
}
impl TextRow {
    pub(super) fn push(
        &mut self,
        text: &str,
        highlight: Option<&str>,
        groups: &[String],
    ) {
        if let Some(last) = self.fragments.last_mut()
            && last.highlight.as_deref() == highlight
            && last.groups == groups
        {
            last.text.push_str(text);
        } else {
            self.fragments.push(Fragment {
                text: text.into(),
                highlight: highlight.map(str::to_owned),
                groups: groups.to_vec(),
            });
        }
        self.width = self
            .width
            .saturating_add(text.width().min(u16::MAX as usize) as u16);
    }
    pub(super) fn source(&mut self, bytes: std::ops::Range<usize>, width: u16) {
        self.sources.push(SourceCell {
            column: self.width.saturating_sub(width),
            width,
            bytes,
        });
    }
    fn ellipsis(&mut self, width: u16) {
        while self.width >= width {
            let Some(last) = self.fragments.last_mut() else {
                break;
            };
            let Some(glyph) = last.text.graphemes(true).next_back() else {
                self.fragments.pop();
                continue;
            };
            self.width = self.width.saturating_sub(glyph.width() as u16);
            last.text.truncate(last.text.len() - glyph.len());
            if last.text.is_empty() {
                self.fragments.pop();
            }
        }
        self.push("…", None, &[]);
    }
}
pub fn natural_width(node: &Node) -> u32 {
    let Content::Text { runs, .. } = &node.content else {
        return 0;
    };
    // 与真实排版采用相同的tab stop，跨Run的字素不能被样式边界切开
    let text = runs.iter().map(|run| run.text.as_str()).collect::<String>();
    if !text.contains('\t') {
        // 整个字符串的Unicode宽度处理跨Run组合字素；无tab时无需逐字素
        // 重建分段再重复调用相同宽度算法。
        return text
            .split('\n')
            .map(|line| line.width() as u32)
            .max()
            .unwrap_or(0);
    }
    text.split('\n')
        .map(|line| {
            let mut width = 0u32;
            for glyph in line.graphemes(true) {
                width = width.saturating_add(if glyph == "\t" {
                    4 - width % 4
                } else {
                    glyph.width() as u32
                });
            }
            width
        })
        .max()
        .unwrap_or(0)
}
pub fn rows(node: &Node, width: u16) -> Result<Vec<TextRow>> {
    let Content::Text { runs, overflow } = &node.content else {
        return Err(invalid("文本排版需要Text节点"));
    };
    if width == 0 {
        return Ok(Vec::new());
    }
    if *overflow == Overflow::WordWrap {
        let rows = super::word_wrap::rows(runs, width);
        if rows.len() > 131_072 {
            return Err(invalid("文本排版超过131072屏幕行"));
        }
        return Ok(rows);
    }
    let text = runs.iter().map(|run| run.text.as_str()).collect::<String>();
    let mut result = vec![TextRow::default()];
    let mut run_index = 0;
    let mut end = runs.first().map_or(0, |run| run.text.len());
    let mut clipped = false;
    let mut source_line = 0;
    for (offset, glyph) in text.grapheme_indices(true) {
        while offset >= end && run_index + 1 < runs.len() {
            run_index += 1;
            end += runs[run_index].text.len();
        }
        if glyph == "\n" {
            source_line += 1;
            result.push(TextRow {
                source_line,
                ..TextRow::default()
            });
            clipped = false;
        } else if !clipped {
            let group =
                runs.get(run_index).and_then(|run| run.highlight.as_deref());
            let groups = runs
                .get(run_index)
                .map_or(&[][..], |run| run.groups.as_slice());
            let column = result.last().unwrap().width;
            let expanded = if glyph == "\t" {
                " ".repeat((4 - column % 4) as usize)
            } else {
                glyph.into()
            };
            let glyph_width = expanded.width();
            if usize::from(column) + glyph_width > usize::from(width) {
                match overflow {
                    Overflow::Wrap | Overflow::WordWrap => {
                        if column > 0 {
                            result.push(TextRow {
                                source_line,
                                ..TextRow::default()
                            });
                        }
                        if glyph_width > usize::from(width) {
                            result.last_mut().unwrap().push("�", group, groups);
                            result
                                .last_mut()
                                .unwrap()
                                .source(offset..offset + glyph.len(), 1);
                        } else {
                            result
                                .last_mut()
                                .unwrap()
                                .push(&expanded, group, groups);
                            result.last_mut().unwrap().source(
                                offset..offset + glyph.len(),
                                glyph_width as u16,
                            );
                        }
                    }
                    Overflow::Clip => clipped = true,
                    Overflow::Ellipsis => {
                        result.last_mut().unwrap().ellipsis(width);
                        clipped = true;
                    }
                }
            } else {
                result.last_mut().unwrap().push(&expanded, group, groups);
                result
                    .last_mut()
                    .unwrap()
                    .source(offset..offset + glyph.len(), glyph_width as u16);
            }
        }
        if result.len() > 131_072 {
            return Err(invalid("文本排版超过131072屏幕行"));
        }
    }
    Ok(result)
}

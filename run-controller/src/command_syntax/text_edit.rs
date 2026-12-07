//! 单参数编辑由宿主构造和验证，不信任扩展返回的文本范围
use super::{ParameterContext, tokenize};

/// 完整单token替换；cursor为编辑完成后的绝对UTF-8偏移
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    /// 原始替换起点
    pub start: usize,
    /// 原始替换终点
    pub end: usize,
    /// 已由宿主引用的完整单参数
    pub replacement: String,
    /// 接受后的光标
    pub cursor: usize,
}
/// 引用一个语义值，普通反斜杠不变；双引号内只转义双引号和反斜杠
pub fn quote_value(value: &str) -> Result<String, String> {
    if value.chars().any(char::is_control) || value.len() > 4096 {
        return Err("候选包含控制符或超过4KiB".into());
    }
    if !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    {
        return Ok(value.into());
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}
impl ParameterContext {
    /// 为一个普通参数生成局部编辑；不支持RawTail或命令词改写
    pub fn edit(
        &self,
        text: &str,
        value: &str,
        space: bool,
    ) -> Result<TextEdit, String> {
        let first = tokenize(text)
            .first()
            .map(|token| token.range.end)
            .unwrap_or(0);
        if (text.starts_with('/') && self.range.start <= first)
            || self.range.end > text.len()
            || self.range.start > self.range.end
            || !text.is_char_boundary(self.range.start)
            || !text.is_char_boundary(self.range.end)
        {
            return Err("候选参数范围无效".into());
        }
        let mut replacement = quote_value(value)?;
        // 现有后缀与空白不改写；仅在末尾接受值时追加一个空格。
        if space && self.range.end == text.len() {
            replacement.push(' ');
        }
        Ok(TextEdit {
            start: self.range.start,
            end: self.range.end,
            cursor: self.range.start + replacement.len(),
            replacement,
        })
    }
}
impl TextEdit {
    /// 校验原始UTF-8范围后替换，不改参数外字节
    pub fn apply(&self, text: &mut String) -> Result<usize, String> {
        if self.start > self.end
            || self.end > text.len()
            || !text.is_char_boundary(self.start)
            || !text.is_char_boundary(self.end)
            || self.cursor < self.start
            || self.cursor > self.start + self.replacement.len()
            || !self.replacement.is_char_boundary(self.cursor - self.start)
        {
            return Err("文本编辑范围或光标无效".into());
        }
        text.replace_range(self.start..self.end, &self.replacement);
        Ok(self.cursor)
    }
}

//! 无求值的纯UTF-8词法器；不使用shell反斜杠规则
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// token末尾的引号状态
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
pub enum Quote {
    /// 未处于引号内
    #[default]
    None,
    /// 单引号未闭合
    Single,
    /// 双引号未闭合
    Double,
}
/// 原始字节范围及解码值；范围包含引号
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// 原始输入UTF-8字节范围
    pub range: Range<usize>,
    /// 仅移除语法引号，不求值
    pub value: String,
    /// 末尾尚未闭合的引号
    pub quote: Quote,
}
/// 切分普通参数，容忍未闭合引号，Windows普通路径反斜杠原样保留
pub fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = vec![];
    let mut chars = text.char_indices().peekable();
    while let Some((start, first)) = chars.next() {
        if first.is_whitespace() {
            continue;
        }
        let mut value = String::new();
        let mut quote = Quote::None;
        let mut end = start;
        let mut current = Some((start, first));
        while let Some((index, character)) = current {
            end = index + character.len_utf8();
            match (quote, character) {
                (Quote::None, '\'') => quote = Quote::Single,
                (Quote::None, '"') => quote = Quote::Double,
                (Quote::Single, '\'') | (Quote::Double, '"') => {
                    quote = Quote::None
                }
                (Quote::Double, '\\') => {
                    if let Some(&(_, next @ ('"' | '\\'))) = chars.peek() {
                        let (index, _) = chars.next().unwrap();
                        end = index + next.len_utf8();
                        value.push(next);
                    } else {
                        value.push(character);
                    }
                }
                _ => value.push(character),
            }
            if quote == Quote::None
                && chars.peek().is_some_and(|(_, c)| c.is_whitespace())
            {
                break;
            }
            current = chars.next();
        }
        tokens.push(Token {
            range: start..end,
            value,
            quote,
        });
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges_quotes_and_windows_paths_are_lossless() {
        let text = "/load  '中文 😀/a b.json' C:\\Users\\name ";
        let tokens = tokenize(text);
        assert_eq!(tokens[1].value, "中文 😀/a b.json");
        assert_eq!(&text[tokens[1].range.clone()], "'中文 😀/a b.json'");
        assert_eq!(tokens[2].value, "C:\\Users\\name");
        assert_eq!(tokens[2].quote, Quote::None);
        let tokens = tokenize("/load \"尚未 完成");
        assert_eq!(tokens[1].quote, Quote::Double);
        assert_eq!(tokens[1].value, "尚未 完成");
    }
}

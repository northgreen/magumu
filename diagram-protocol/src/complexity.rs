//! Mermaid 布局前的结构上界，不把显示标签当成节点或语句。
//!
//! 这里不是语法解析器：去除字符串、节点形状中的正文、边标签和注释后，
//! 统计剩余结构。语法错误仍交给布局后端；硬超时和进程限额独立生效。
use std::collections::BTreeSet;

const MAX_STATEMENTS: usize = 64;
const MAX_TOKENS: usize = 512;
const MAX_NODE_IDENTIFIERS: usize = 64;
const MAX_SUBGRAPH_DEPTH: usize = 16;
const MAX_EDGE_MARKERS: usize = 128;
const MAX_PUNCTUATION: usize = 512;

/// 检查有界源码的结构上界；调用者先执行原始字节数和安全检查。
pub(super) fn exceeds_budget(source: &str) -> bool {
    let structure = structural_source(source);
    let statements = structure
        .split(['\n', ';'])
        .filter(|statement| !statement.trim().is_empty());
    if statements.clone().count() > MAX_STATEMENTS
        || structure.split_whitespace().count() > MAX_TOKENS
        || structure.matches("--").count() + structure.matches("->").count()
            > MAX_EDGE_MARKERS
        || structure.chars().filter(|c| "-{}[]()".contains(*c)).count()
            > MAX_PUNCTUATION
    {
        return true;
    }

    let header = structure.split_whitespace().next().unwrap_or("");
    if !matches!(header, "flowchart" | "graph") {
        return false;
    }

    let mut identifiers = BTreeSet::new();
    let mut depth = 0usize;
    for statement in statements {
        let statement = statement.trim();
        let command = statement.split_whitespace().next().unwrap_or("");
        match command {
            "graph" | "flowchart" | "direction" | "style" | "classDef"
            | "class" | "linkStyle" => {
                continue;
            }
            "subgraph" => {
                depth += 1;
                if depth > MAX_SUBGRAPH_DEPTH {
                    return true;
                }
                continue;
            }
            "end" => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        // 重复引用只计一次。未加引号的边说明仍保守视作候选标识符，
        // 不尝试在此实现第二套 Mermaid 语法解析和错误恢复。
        for token in statement.split(|c: char| !c.is_alphanumeric() && c != '_')
        {
            if !token.is_empty() {
                identifiers.insert(token);
                if identifiers.len() > MAX_NODE_IDENTIFIERS {
                    return true;
                }
            }
        }
    }
    false
}

/// 保留结构字符，标签整体换成空白，避免跨标签意外拼接两个标识符。
/// 标签内换行不构成新的图语句；标签外换行与分号保持原样。
fn structural_source(source: &str) -> String {
    let mut chars = source.chars().peekable();
    let mut output = String::with_capacity(source.len());
    while let Some(character) = chars.next() {
        match character {
            '%' if chars.peek() == Some(&'%') => {
                chars.next();
                for character in chars.by_ref() {
                    if character == '\n' {
                        output.push('\n');
                        break;
                    }
                }
            }
            '"' | '\'' | '`' => {
                skip_quote(&mut chars, character);
                output.push(' ');
            }
            '[' | '(' | '{' => {
                skip_label(&mut chars, character);
                output.push(' ');
            }
            '|' => {
                // Mermaid 的 |标签| 可包含引号；引号内的竖线不能提前结束。
                while let Some(character) = chars.next() {
                    match character {
                        '"' | '\'' | '`' => skip_quote(&mut chars, character),
                        '|' => break,
                        _ => {}
                    }
                }
                output.push(' ');
            }
            _ => output.push(character),
        }
    }
    output
}

fn skip_quote(chars: &mut impl Iterator<Item = char>, delimiter: char) {
    while let Some(character) = chars.next() {
        if character == '\\' {
            chars.next();
        } else if character == delimiter {
            break;
        }
    }
}

fn skip_label(chars: &mut impl Iterator<Item = char>, opening: char) {
    let mut closing = vec![matching_close(opening)];
    while let Some(character) = chars.next() {
        match character {
            '"' | '\'' | '`' => skip_quote(chars, character),
            '[' | '(' | '{' => closing.push(matching_close(character)),
            _ if closing.last() == Some(&character) => {
                closing.pop();
                if closing.is_empty() {
                    break;
                }
            }
            _ => {}
        }
    }
}

fn matching_close(opening: char) -> char {
    match opening {
        '[' => ']',
        '(' => ')',
        '{' => '}',
        _ => unreachable!("only Mermaid shape delimiters are passed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_comments_do_not_consume_structural_budgets() {
        let label = "Rust::Type / Record{type_name, fields}<br/> ".repeat(20);
        let source = format!(
            "graph LR\n subgraph runtime[\"运行时 · {label}\"]\n\
             A[\"{label}\"] -->|\"{label}\"| B([\"结果\"])\n end\n\
             %% {}",
            "ignored\n%% ".repeat(80)
        );
        assert!(source.len() <= crate::MAX_SOURCE);
        assert!(!exceeds_budget(&source));
    }

    #[test]
    fn escaped_quotes_brackets_and_newlines_in_labels_are_not_structure() {
        let source = r#"graph LR
            A["one \"quoted\" [label] ; --> subgraph
            two"] -->|"edge | description"| B("done")
        "#;
        let structure = structural_source(source);
        assert_eq!(structure.matches("-->").count(), 1);
        assert!(!structure.contains("subgraph"));
        assert!(!exceeds_budget(source));
    }

    #[test]
    fn genuine_structural_excess_is_still_rejected() {
        let nodes = (0..65)
            .map(|id| format!("N{id}"))
            .collect::<Vec<_>>()
            .join(" --> ");
        assert!(exceeds_budget(&format!("graph LR\n{nodes}")));
        assert!(exceeds_budget(&format!(
            "graph LR\n{}",
            "A-->B\n".repeat(100)
        )));
        assert!(exceeds_budget(&format!("graph LR\n{}", "A-->".repeat(130))));
        let nested = format!(
            "graph LR\n{}A-->B\n{}",
            "subgraph group\n".repeat(17),
            "end\n".repeat(17)
        );
        assert!(exceeds_budget(&nested));
    }

    #[test]
    fn repeated_node_references_do_not_inflate_node_count() {
        let source = format!("graph LR\n{}", "A-->B\n".repeat(50));
        assert!(!exceeds_budget(&source));
    }
}

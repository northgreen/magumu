//! 工具详情的语义排版；完整 Schema 保持原值，只添加阅读层次。
use super::{Line, Span, Style, lines, safe};
use magumu_session_api::{Result, tool_inspection::InspectedTool};
use serde::Serialize;

fn styled(text: impl Into<String>, group: &str) -> Line<'static> {
    Line::styled(safe(&text.into()), Style::group(group))
}

fn section(output: &mut Vec<Line<'static>>, title: &str) {
    output.push(Line::default());
    output.push(styled(title, "ui.title"));
}

/// 基本信息先于完整说明，Schema 与权限各有独立标题。
pub(super) fn tool(
    tool: &InspectedTool,
    permissions: &str,
) -> Result<Vec<Line<'static>>> {
    let spec = &tool.spec;
    let mut output = vec![styled(format!("工具 {}", spec.name), "ui.title")];
    output.push(styled(
        format!(
            "状态：{}（enabled={}） · 代次：{} · 权限类别：{:?}",
            if tool.enabled {
                "已启用"
            } else {
                "未启用"
            },
            tool.enabled,
            spec.generation,
            spec.permission,
        ),
        "ui.muted",
    ));
    section(&mut output, "说明");
    output.extend(lines(&spec.description));
    section(&mut output, "输入参数 · input schema");
    json(&mut output, &spec.input)?;
    section(&mut output, "输出结构 · output schema");
    json(&mut output, &spec.output)?;
    section(&mut output, "权限策略");
    output.push(styled(
        "参数授权：尚未求值（NotEvaluated），执行时按实际参数判断",
        "diagnostic.info",
    ));
    output.push(styled("默认规则 · default_policy", "ui.accent"));
    json(&mut output, &spec.default_policy)?;
    section(&mut output, "来源链");
    output.extend(lines(&format!("{:#?}", tool.sources)));
    section(&mut output, "权限配置与授权上限");
    output.extend(lines(permissions));
    Ok(output)
}

/// 对 serde 输出着色，不删减 Schema 关键字，保留转义和缩进。
fn json(output: &mut Vec<Line<'static>>, value: &impl Serialize) -> Result<()> {
    for line in serde_json::to_string_pretty(value)?.lines() {
        output.push(json_line(line));
    }
    Ok(())
}

fn json_line(text: &str) -> Line<'static> {
    let mut spans = Vec::new();
    let mut offset = 0;
    let bytes = text.as_bytes();
    while offset < bytes.len() {
        let start = offset;
        let (end, group) = if bytes[start] == b'"' {
            let end = string_end(bytes, start);
            let group = if text[end..].trim_start().starts_with(':') {
                "ui.accent"
            } else {
                "syntax.string"
            };
            (end, group)
        } else if bytes[start].is_ascii_alphanumeric() || bytes[start] == b'-' {
            let mut end = start + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric()
                    || matches!(bytes[end], b'.' | b'+' | b'-'))
            {
                end += 1;
            }
            let group = if bytes[start].is_ascii_digit() || bytes[start] == b'-'
            {
                "syntax.number"
            } else {
                "syntax.keyword"
            };
            (end, group)
        } else {
            // JSON 字符串外仅有 ASCII 标点和缩进。
            (start + 1, "ui.muted")
        };
        spans.push(Span::styled(
            text[start..end].to_owned(),
            Style::group(group),
        ));
        offset = end;
    }
    Line::from(spans)
}

fn string_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start + 1;
    while end < bytes.len() {
        match bytes[end] {
            b'\\' => end += 2,
            b'"' => return end + 1,
            _ => end += 1,
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn json_styles_preserve_every_character(
            key in ".{0,80}", value in ".{0,160}", count in any::<i64>(),
        ) {
            let data = serde_json::json!({
                key: [value, count.to_string(), "引号\"和\\路径"],
                "minimum": count, "additionalProperties": false,
            });
            let original = serde_json::to_string_pretty(&data).unwrap();
            let mut output = vec![];
            json(&mut output, &data).unwrap();
            let displayed = output.iter().map(ToString::to_string)
                .collect::<Vec<_>>().join("\n");
            prop_assert_eq!(displayed, original);
            prop_assert!(output.iter().flat_map(|line| &line.spans)
                .any(|span| span.style.groups.iter()
                    .any(|group| group == "ui.accent")));
        }
    }
}

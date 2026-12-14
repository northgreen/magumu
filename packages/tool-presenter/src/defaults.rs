//! 内置展示只读已接受的参数与结果；绝不重新读取文件或重跑命令来生成画面
use super::*;
use crate::text::{Line, Span, Style};
mod compact;

fn sorted(value: &serde_json::Value) -> serde_json::Value {
    let mut output = value.clone();
    output.sort_all_objects();
    output
}

pub(super) fn project(
    source: &ExecutionView,
    detail: bool,
    mut code: impl FnMut(&str, &str) -> Vec<Line<'static>>,
) -> Vec<Line<'static>> {
    if !detail && let Some(lines) = compact::project(source) {
        return lines;
    }
    let limit = if detail { 4096 } else { 12 };
    let mut lines = Vec::new();
    let output = source.output.as_ref();
    match source.name.as_str() {
        "fs.read" => {
            let path = source.arguments["path"].as_str().unwrap_or("未知路径");
            let content = output
                .and_then(|value| {
                    value.get("content").or_else(|| value.get("text"))
                })
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let count = content.lines().count();
            // 输出坐标为实际页首；续页参数自身没有 start_line。
            let start = output
                .and_then(|value| value["start_line"].as_u64())
                .or_else(|| source.arguments["start_line"].as_u64())
                .unwrap_or(1);
            let fragment = output
                .and_then(|value| value["start_line_byte"].as_u64())
                .unwrap_or(0);
            let range = if count == 0 {
                if output
                    .and_then(|value| {
                        value.get("content").or_else(|| value.get("text"))
                    })
                    .and_then(serde_json::Value::as_str)
                    .is_some()
                {
                    "空文件 · 0行".into()
                } else {
                    "未返回文本内容 · F5 查看原始记录".into()
                }
            } else {
                format!(
                    "行 {}–{} / {}行",
                    start,
                    start.saturating_add(
                        count.min(limit).saturating_sub(1) as u64
                    ),
                    count
                )
            };
            lines.push(Line::raw(format!(
                "路径 {} · {range}",
                crate::safe(path)
            )));
            if fragment > 0 {
                lines.push(Line::raw(format!(
                    "首行续接（第 {fragment} 字节起）"
                )));
            }
            if let Some(value) = output {
                let status = match value["complete"].as_bool() {
                    Some(true) => "所选范围已完整返回",
                    Some(false) => "分页未完成；使用 next 续读",
                    None => "完整性未知；请核对原始记录",
                };
                lines.push(Line::raw(status));
                if value["complete"] == false && !value["next"].is_null() {
                    lines.push(Line::raw(format!(
                        "下一页起始：{}",
                        value["next"]
                    )));
                }
            }
            let source_code =
                content.lines().take(limit).collect::<Vec<_>>().join("\n");
            let extension = std::path::Path::new(path)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let numbered = code(&source_code, extension)
                .into_iter()
                .enumerate()
                .map(|(index, mut line)| {
                    line.spans.insert(
                        0,
                        Span::styled(
                            format!(
                                "{:>5} │ ",
                                start.saturating_add(index as u64)
                            ),
                            Style::group("ui.muted"),
                        ),
                    );
                    line
                });
            lines.extend(numbered);
            folded(&mut lines, count, limit);
        }
        "fs.patch" => {
            lines.push(Line::raw(format!(
                "路径 {} · {}",
                crate::safe(
                    source.arguments["path"].as_str().unwrap_or("未知路径")
                ),
                if source
                    .output
                    .as_ref()
                    .is_some_and(|value| value["written"] == true)
                {
                    "修改已写入"
                } else {
                    "修改未确认"
                }
            )));
            let old = source.arguments["expected"].as_str().unwrap_or("");
            let new = source.arguments["replacement"].as_str().unwrap_or("");
            lines.extend(diff(old, new, limit));
        }
        "process.exec" => {
            let command = source.arguments["program"]
                .as_str()
                .or_else(|| source.arguments["command"].as_str())
                .unwrap_or("");
            lines.push(Line::raw(format!("命令 {}", crate::safe(command))));
            if let Some(args) = source.arguments.get("args") {
                lines.push(Line::raw(format!(
                    "参数数组 {}",
                    crate::safe(&sorted(args).to_string())
                )));
            }
            if let Some(output) = output {
                lines.push(Line::raw(format!(
                    "退出码 {}",
                    output
                        .get("exit_code")
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "未知".into())
                )));
                for (name, color) in
                    [("stdout", "ui.text"), ("stderr", "diagnostic.error")]
                {
                    lines.push(Line::styled(
                        name.to_uppercase(),
                        Style::group(color),
                    ));
                    let value = output[name].as_str().unwrap_or("");
                    if value.is_empty() {
                        lines.push(Line::styled(
                            "（空）",
                            Style::group("ui.muted"),
                        ));
                    } else {
                        lines.extend(value.lines().take(limit).map(|line| {
                            Line::styled(crate::safe(line), Style::group(color))
                        }));
                        folded(&mut lines, value.lines().count(), limit);
                    }
                }
                if output["truncated"].as_bool() == Some(true) {
                    lines.push(Line::raw("输出已截断（超出显示长度限制）"));
                }
            }
        }
        _ => {
            if let Some(output) = output {
                let json = serde_json::to_string_pretty(&sorted(output))
                    .unwrap_or_else(|_| "结果无法格式化".into());
                lines.extend(
                    json.lines()
                        .take(limit)
                        .map(|line| Line::raw(crate::safe(line))),
                );
                folded(&mut lines, json.lines().count(), limit);
            }
        }
    }
    if lines.is_empty() {
        lines.push(Line::styled("暂无结果", Style::group("ui.muted")));
    }
    lines
}
fn folded(lines: &mut Vec<Line<'static>>, count: usize, limit: usize) {
    if count > limit {
        lines.push(Line::styled(
            format!("…折叠 {} 行 · F5 查看详情与完整原始JSON", count - limit),
            Style::group("ui.muted"),
        ));
    }
}
/// 使用公共前后缀构造一个连续变更区，不把差异计算升级成二次复杂度的全文件LCS
fn diff(old: &str, new: &str, limit: usize) -> Vec<Line<'static>> {
    let old = old.split_inclusive('\n').collect::<Vec<_>>();
    let new = new.split_inclusive('\n').collect::<Vec<_>>();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let removed = old.len() - prefix - suffix;
    let added = new.len() - prefix - suffix;
    let mut lines = vec![Line::raw(format!(
        "差异：-{removed}行 +{added}行（连续修改区）"
    ))];
    if removed == 0 && added == 0 {
        return lines;
    }
    let before = prefix.saturating_sub(3);
    let after = suffix.min(3);
    lines.push(Line::styled(
        format!(
            "@@ -{},{} +{},{} @@",
            before + 1,
            prefix - before + removed + after,
            before + 1,
            prefix - before + added + after
        ),
        Style::group("diff.header"),
    ));
    let changes = old[before..prefix]
        .iter()
        .map(|line| (' ', *line))
        .chain(
            old[prefix..old.len() - suffix]
                .iter()
                .map(|line| ('-', *line)),
        )
        .chain(
            new[prefix..new.len() - suffix]
                .iter()
                .map(|line| ('+', *line)),
        )
        .chain(
            old[old.len() - suffix..]
                .iter()
                .take(after)
                .map(|line| (' ', *line)),
        );
    let count = prefix - before + removed + added + after;
    for (kind, line) in changes.take(limit) {
        lines.push(Line::styled(
            format!("{kind}{}", crate::safe(line.trim_end_matches('\n'))),
            Style::group(match kind {
                '-' => "diagnostic.error",
                '+' => "diff.add",
                _ => "ui.text",
            }),
        ));
        if !line.ends_with('\n') {
            lines.push(Line::styled(
                "\\ No newline at end of file",
                Style::group("ui.muted"),
            ));
        }
    }
    folded(&mut lines, count, limit);
    lines
}

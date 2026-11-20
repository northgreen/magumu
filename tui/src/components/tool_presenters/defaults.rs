//! 内置展示只读已接受的参数与结果；绝不重新读取文件或重跑命令来生成画面
use super::*;
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

pub(super) fn project(source: &ToolExecution, detail: bool) -> Vec<NativeBlock> {
    let limit = if detail { 4096 } else { 12 };
    let mut lines = Vec::new();
    let output = source.output.as_ref();
    match source.name.as_str() {
        "fs.read" => {
            let path = source.arguments["path"].as_str().unwrap_or("未知路径");
            let content = output
                .and_then(|value| value.get("content").or_else(|| value.get("text")))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let count = content.lines().count();
            let start = source.arguments["start_line"].as_u64().unwrap_or(1);
            let range = if count == 0 {
                if output
                    .and_then(|value| value.get("content").or_else(|| value.get("text")))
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
                    start.saturating_add(count.min(limit).saturating_sub(1) as u64),
                    count
                )
            };
            lines.push(Line::raw(format!(
                "路径 {} · {range}",
                crate::render::safe(path)
            )));
            let code = content.lines().take(limit).collect::<Vec<_>>().join("\n");
            let extension = std::path::Path::new(path)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let numbered = crate::render::markdown::code(&code, extension)
                .into_iter()
                .enumerate()
                .map(|(index, mut line)| {
                    line.spans.insert(
                        0,
                        Span::styled(
                            format!("{:>5} │ ", start.saturating_add(index as u64)),
                            Style::default().fg(Color::DarkGray),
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
                crate::render::safe(source.arguments["path"].as_str().unwrap_or("未知路径")),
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
            lines.push(Line::raw(format!("命令 {}", crate::render::safe(command))));
            if let Some(args) = source.arguments.get("args") {
                lines.push(Line::raw(format!(
                    "参数数组 {}",
                    crate::render::safe(&args.to_string())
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
                for (name, color) in [("stdout", Color::Gray), ("stderr", Color::LightRed)] {
                    lines.push(Line::styled(
                        name.to_uppercase(),
                        Style::default().fg(color),
                    ));
                    let value = output[name].as_str().unwrap_or("");
                    if value.is_empty() {
                        lines.push(Line::styled("（空）", Style::default().fg(Color::DarkGray)));
                    } else {
                        lines.extend(value.lines().take(limit).map(|line| {
                            Line::styled(crate::render::safe(line), Style::default().fg(color))
                        }));
                        folded(&mut lines, value.lines().count(), limit);
                    }
                }
                if output["truncated"].as_bool() == Some(true) {
                    lines.push(Line::raw("执行器已标记输出截断；未捕获部分不在本记录内"));
                }
            }
        }
        _ => {
            if let Some(output) = output {
                let json = serde_json::to_string_pretty(output)
                    .unwrap_or_else(|_| "结果无法格式化".into());
                lines.extend(
                    json.lines()
                        .take(limit)
                        .map(|line| Line::raw(crate::render::safe(line))),
                );
                folded(&mut lines, json.lines().count(), limit);
            }
        }
    }
    if lines.is_empty() {
        lines.push(Line::styled(
            "暂无结果",
            Style::default().fg(Color::DarkGray),
        ));
    }
    vec![NativeBlock {
        lines: lines.into(),
        ..Default::default()
    }]
}
fn folded(lines: &mut Vec<Line<'static>>, count: usize, limit: usize) {
    if count > limit {
        lines.push(Line::styled(
            format!("…折叠 {} 行 · F5 查看详情与完整原始JSON", count - limit),
            Style::default().fg(Color::DarkGray),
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
        Style::default().fg(Color::Cyan),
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
            format!("{kind}{}", crate::render::safe(line.trim_end_matches('\n'))),
            Style::default().fg(match kind {
                '-' => Color::LightRed,
                '+' => Color::LightGreen,
                _ => Color::Gray,
            }),
        ));
        if !line.ends_with('\n') {
            lines.push(Line::styled(
                "\\ No newline at end of file",
                Style::default().fg(Color::DarkGray),
            ));
        }
    }
    folded(&mut lines, count, limit);
    lines
}
#[cfg(test)]
mod tests;

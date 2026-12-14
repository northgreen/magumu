//! 从内置工具结果提取紧凑预览；原始记录由宿主保留。
use crate::ExecutionView;
use crate::text::{Line, Style};
use serde_json::Value;

const TEXT_WIDTH: usize = 120;
const DIRECTORY_ENTRIES: usize = 10;
const CONTEXT_PAGES: usize = 3;

#[cfg(test)]
mod tests;

pub(super) fn project(source: &ExecutionView) -> Option<Vec<Line<'static>>> {
    let render = match source.name.as_str() {
        "history.read" => history,
        "ctx_expand" => context,
        "fs.list" => directory,
        _ => return None,
    };
    let output = source.output.as_ref()?;
    Some(
        std::iter::successors(Some(output), |&value| value.get("result"))
            .take(3)
            .find_map(|value| render(value, &source.arguments))
            .unwrap_or_else(|| vec![hint("无法生成预览 · F5 查看原始记录")]),
    )
}

fn directory(value: &Value, args: &Value) -> Option<Vec<Line<'static>>> {
    let entries = value.get("entries")?.as_array()?;
    let path = args["path"].as_str().filter(|path| !path.is_empty());
    let path = inline(path.unwrap_or("."));
    let mut lines =
        vec![Line::raw(format!("目录 {path} · {} 项", entries.len()))];
    for entry in entries.iter().take(DIRECTORY_ENTRIES) {
        lines.push(Line::raw(format!("• {}", inline(entry.as_str()?))));
    }
    remaining(&mut lines, entries.len(), DIRECTORY_ENTRIES, "项");
    Some(lines)
}

fn history(value: &Value, _: &Value) -> Option<Vec<Line<'static>>> {
    let mut title = history_title(&value["metadata"], value["part"].as_str()?)?;
    let text = value["text"].as_str()?;
    let count = text.chars().count();
    let total = value["total_chars"].as_u64()?;
    let more = !value["complete"].as_bool()?;
    title.push_str(&format!(" · {count}/{total} 字符"));
    pagination(&mut title, more);
    let mut lines = vec![Line::raw(title)];
    let messages = value["metadata"]["messages"].as_array();
    let single_tool = messages.is_some_and(|messages| {
        messages.len() == 1 && messages[0]["role"] == "tool"
    });
    if single_tool {
        preview_tool_message(&mut lines, text);
    } else {
        preview(&mut lines, text, 8);
    }
    Some(lines)
}

fn history_title(metadata: &Value, part: &str) -> Option<String> {
    match metadata["kind"].as_str()? {
        "messages" => {
            let count = metadata["messages"].as_array()?.len();
            Some(format!("历史消息 · {count} 条"))
        }
        "tool_execution" => {
            let name = inline(metadata["name"].as_str()?);
            let part = match part {
                "output" => "输出",
                "arguments" => "参数",
                "error" => "错误",
                _ => return None,
            };
            Some(format!("历史工具 · {name} · {part}"))
        }
        _ => None,
    }
}

fn context(value: &Value, args: &Value) -> Option<Vec<Line<'static>>> {
    let range = value.pointer("/page/Ok").unwrap_or(value);
    if let Some(pages) = range["pages"].as_array() {
        return context_pages(pages, range, args);
    }
    if range["source"]["session"] != "git_commit" {
        return None;
    }
    let text = range["text"].as_str()?;
    let mut title = "恢复提交档案".to_owned();
    pagination(&mut title, !range["next_offset"].is_null());
    let mut lines = vec![Line::raw(title)];
    match context_part(range, args) {
        "content" => preview(&mut lines, text, 8),
        _ => preview_encoded(&mut lines, text, "text", 8),
    }
    Some(lines)
}

fn context_pages(
    pages: &[Value],
    range: &Value,
    args: &Value,
) -> Option<Vec<Line<'static>>> {
    let mut title = format!("恢复上下文 · {} 段", pages.len());
    pagination(&mut title, !range["next_source"].is_null());
    let mut lines = vec![Line::raw(title)];
    for (index, page) in pages.iter().take(CONTEXT_PAGES).enumerate() {
        let text = page["text"].as_str()?;
        let part = context_part(page, args);
        let label = match part {
            "content" => "正文",
            "call" => "工具调用",
            _ => "消息",
        };
        lines.push(hint(format!("{} · {label}", index + 1)));
        match part {
            "content" => preview(&mut lines, text, 1),
            "call" => preview_encoded(&mut lines, text, "name", 1),
            _ => preview_encoded(&mut lines, text, "content", 1),
        }
    }
    remaining(&mut lines, pages.len(), CONTEXT_PAGES, "段");
    Some(lines)
}

fn context_part(page: &Value, args: &Value) -> &'static str {
    match &page["source"]["part"] {
        Value::String(part) if part == "Content" => "content",
        Value::String(part) if part == "Message" => "message",
        part if part.get("Call").is_some() => "call",
        _ => match args["part"].as_str() {
            Some("content") => "content",
            Some("call") => "call",
            None if args["verbose"] == false => "content",
            _ => "message",
        },
    }
}

fn preview_encoded(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    field: &str,
    limit: usize,
) {
    let value = serde_json::from_str::<Value>(text).ok();
    let Some(value) = value else {
        lines.push(hint("此页无可预览正文 · F5 查看原始记录"));
        return;
    };
    let Some(text) = value[field].as_str() else {
        lines.push(hint("此页无可预览正文 · F5 查看原始记录"));
        return;
    };
    if field == "content" && value["role"] == "tool" {
        preview_tool_message(lines, text);
        return;
    }
    preview(lines, text, limit);
}

fn preview_tool_message(lines: &mut Vec<Line<'static>>, text: &str) {
    let value = serde_json::from_str::<Value>(text).ok();
    let payload = value.as_ref().and_then(|value| value.get("result"));
    let body = payload.and_then(|value| {
        value.as_str().or_else(|| {
            ["content", "text", "stdout"]
                .iter()
                .find_map(|key| value[*key].as_str())
        })
    });
    if let Some(body) = body {
        preview(lines, body, 1);
    } else {
        lines.push(hint("工具结果 · F5 查看原始记录"));
    }
}

fn preview(lines: &mut Vec<Line<'static>>, text: &str, limit: usize) {
    if text.is_empty() {
        lines.push(hint("（空）"));
        return;
    }
    let mut body = text.lines().peekable();
    for index in 0..limit {
        let Some(line) = body.next() else { break };
        let rest = index + 1 == limit && body.peek().is_some();
        lines.push(Line::raw(shorten(line, rest)));
    }
}

fn inline(text: &str) -> String {
    shorten(text, false)
}

fn shorten(text: &str, rest: bool) -> String {
    let mut chars = text.chars();
    let mut preview: String = chars
        .by_ref()
        .take(TEXT_WIDTH)
        .map(|c| if c.is_control() { '�' } else { c })
        .collect();
    if rest || chars.next().is_some() {
        preview.push('…');
    }
    preview
}

fn pagination(title: &mut String, more: bool) {
    if more {
        title.push_str(" · 尚有后续");
    }
}

fn remaining(
    lines: &mut Vec<Line<'static>>,
    total: usize,
    shown: usize,
    unit: &str,
) {
    if total > shown {
        lines.push(hint(format!(
            "…另有 {} {unit} · F5 查看完整记录",
            total - shown
        )));
    }
}

fn hint(text: impl Into<std::borrow::Cow<'static, str>>) -> Line<'static> {
    Line::styled(text, Style::group("ui.muted"))
}

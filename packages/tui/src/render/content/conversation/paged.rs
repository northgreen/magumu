//! Present a chronological range without exposing storage page boundaries.
use super::*;
use crate::components::history_pages::{
    DisplaySource as Entry, View as HistoryView,
};
use crate::history_pages::{HistoryLine, HistoryLinePart as Part};
use std::{borrow::Cow, sync::Arc};

pub(super) fn blocks(
    ui: &Ui,
    agent: Id,
    view: HistoryView<'_>,
) -> Option<Vec<NativeBlock>> {
    match view {
        HistoryView::Memory => None,
        HistoryView::Loading => Some(vec![text(styled_text("正在读取对话…"))]),
        HistoryView::Empty => Some(vec![text(styled_text("暂无已确认历史"))]),
        HistoryView::Failed(error) => {
            Some(vec![text(styled_text(&format!("历史读取失败：{error}")))])
        }
        HistoryView::Sources(slices, unseen) => {
            let mut blocks = Vec::new();
            for message in slices.chunk_by(continues) {
                blocks.extend(source_blocks(ui, agent, message));
            }
            if unseen {
                blocks.push(text(styled_text("有新消息 · End 回到最新")));
            }
            Some(blocks)
        }
    }
}

fn continues(before: &Entry<'_>, after: &Entry<'_>) -> bool {
    let (before, after) = (before.0, after.0);
    before.metadata.source == after.metadata.source
        && before.body_offset.checked_add(before.bytes.len() as u64)
            == Some(after.body_offset)
}

fn content<'a>(entries: &[Entry<'a>]) -> Result<Cow<'a, str>, ()> {
    if entries.len() == 1 {
        return std::str::from_utf8(entries[0].0.bytes)
            .map(Cow::Borrowed)
            .map_err(|_| ());
    }
    let bytes = entries
        .iter()
        .flat_map(|(slice, _, _)| slice.bytes)
        .copied()
        .collect();
    String::from_utf8(bytes).map(Cow::Owned).map_err(|_| ())
}

fn source_blocks(
    ui: &Ui,
    agent: Id,
    entries: &[Entry<'_>],
) -> Vec<NativeBlock> {
    let (first, header, _) = &entries[0];
    if header.role == "tool" {
        return tool_blocks(ui, agent, entries);
    }
    let Ok(content) = content(entries) else {
        return vec![text(styled_text("历史正文 UTF-8 编码无效"))];
    };
    let before = first.body_offset > 0;
    let after = entries.last().unwrap().0.next.is_some();
    // A bounded excerpt may begin inside a Markdown construct. Keep the
    // original text in that case so loading neighbours cannot restyle it.
    let complete = entries.len() == 1 && !before && !after;
    let id = |part| HistoryLine {
        message: first.metadata.source.message,
        digest: first.metadata.source.digest,
        part,
    };
    let mut lines = Vec::new();
    if !before {
        let title = header.role.to_uppercase();
        lines.push(tagged(
            Line::styled(
                safe(&title),
                Style::group(ACCENT).add_modifier(Modifier::BOLD),
            ),
            id(Part::Heading),
        ));
    }
    let mut blocks = Vec::new();
    if header.role == "assistant" && complete {
        blocks.push(text(lines));
        let mut row = 0;
        let formatted = crate::render::markdown::ready(
            &content,
            false,
            ui.diagram_cache_owner,
        );
        blocks.extend(formatted.iter().cloned().map(|mut block| {
            tag_formatted(&mut block, &mut || {
                let part = Part::Formatted(row);
                row += 1;
                id(part)
            });
            block
        }));
    } else {
        let mut offset = first.body_offset;
        for source in content.split_inclusive('\n') {
            let line = source
                .strip_suffix('\n')
                .map_or(source, |line| line.strip_suffix('\r').unwrap_or(line));
            lines.push(tagged(Line::raw(safe(line)), id(Part::Body(offset))));
            offset += source.len() as u64;
        }
        if header.role == "assistant" {
            blocks.push(text(lines));
        } else {
            let background = if header.role == "user" {
                USER_BG
            } else {
                TOOL_BG
            };
            let mut block = card(lines, background);
            block.card_continues_before = before;
            block.card_continues_after = after;
            blocks.push(block);
        }
    }
    if !after {
        let mut footer = Vec::new();
        if header.call_count > 0 {
            footer.extend(styled_text(&format!(
                "工具调用：{} 项",
                header.call_count
            )));
        }
        if header.failed {
            footer.extend(styled_text("本条消息结束时发生错误"));
        }
        footer.push(Line::raw(""));
        for (row, line) in footer.iter_mut().enumerate() {
            line.history = Some(id(Part::Footer(row)));
        }
        blocks.push(text(footer));
    }
    blocks
}

fn tool_blocks(ui: &Ui, agent: Id, entries: &[Entry<'_>]) -> Vec<NativeBlock> {
    use crate::components::history_pages::tool;
    let (slice, header, call) = &entries[0];
    let mut block = if let Some(source) =
        tool::legacy_execution(ui, agent, *slice, header, *call)
    {
        let reference = ToolRef {
            run: source.run,
            call: source.id.clone(),
        };
        tool_card(ui, reference, Arc::new(Vec::new()), Some(source))
    } else {
        let reference = tool::reference(*slice, header);
        let mut lines = vec![Line::styled(
            call.map_or_else(
                || "工具结果 · 工具信息不可用".into(),
                |call| format!("TOOL {}", safe(&call.name)),
            ),
            Style::group(ACCENT).add_modifier(Modifier::BOLD),
        )];
        if let Some(args) = call.and_then(|call| call.arguments.as_ref()) {
            lines.push(Line::styled(arguments(args), Style::group(MUTED)));
        }
        if !slice.bytes.is_empty() {
            let (preview, truncated) = tool_preview(slice.bytes);
            let preview = if !truncated
                && slice.body_offset == 0
                && slice.next.is_none()
            {
                Cow::Owned(super::super::tool_preview::readable(preview, true))
            } else {
                Cow::Borrowed(preview)
            };
            lines.extend(preview.lines().take(8).map(|line| {
                Line::raw(safe(&line.chars().take(160).collect::<String>()))
            }));
        }
        if reference.is_some() {
            lines.push(Line::raw("F5 查看原始记录"));
        } else if lines.len() == 1 {
            lines.push(Line::raw("原始结果保存在历史记录中"));
        }
        let mut block = card(lines, TOOL_BG);
        block.tool = reference;
        block
    };
    let mut row = 0;
    tag_formatted(&mut block, &mut || {
        let part = Part::Formatted(row);
        row += 1;
        HistoryLine {
            message: slice.metadata.source.message,
            digest: slice.metadata.source.digest,
            part,
        }
    });
    vec![block, text(vec![Line::raw("")])]
}

fn tool_preview(bytes: &[u8]) -> (&str, bool) {
    let prefix = &bytes[..bytes.len().min(4096)];
    let preview = std::str::from_utf8(prefix).unwrap_or_else(|error| {
        std::str::from_utf8(&prefix[..error.valid_up_to()]).unwrap_or_default()
    });
    (preview, preview.len() != bytes.len())
}

fn tagged(mut line: Line<'static>, id: HistoryLine) -> Line<'static> {
    line.history = Some(id);
    line
}

fn tag_formatted(
    block: &mut NativeBlock,
    next: &mut impl FnMut() -> HistoryLine,
) {
    for line in Arc::make_mut(&mut block.lines) {
        line.history = Some(next());
    }
    if let Some(table) = &mut block.table {
        let table = Arc::make_mut(table);
        for line in table
            .headings
            .iter_mut()
            .chain(table.rows.iter_mut().flatten())
        {
            line.history = Some(next());
        }
    }
    for child in Arc::make_mut(&mut block.children) {
        tag_formatted(child, next);
    }
}

#[cfg(test)]
mod tests {
    use super::tool_preview;

    #[test]
    fn preview_caps_bytes_without_splitting_utf8() {
        let long = "界".repeat(1_000_000);
        let (preview, truncated) = tool_preview(long.as_bytes());
        assert_eq!(preview.len(), 4095);
        assert!(truncated);
        assert_eq!(tool_preview("界".as_bytes()), ("界", false));
    }
}

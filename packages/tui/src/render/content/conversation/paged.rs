//! Present a chronological range without exposing storage page boundaries.
use super::*;
use crate::components::history_pages::View as HistoryView;
use crate::history_pages::{HistoryLine, HistoryLinePart as Part, SourceSlice};
use magumu_session_api::history::HistoryPresentation;
use std::{borrow::Cow, sync::Arc};

type Entry<'a> = (SourceSlice<'a>, HistoryPresentation);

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
        .flat_map(|(slice, _)| slice.bytes)
        .copied()
        .collect();
    String::from_utf8(bytes).map(Cow::Owned).map_err(|_| ())
}

fn source_blocks(
    ui: &Ui,
    agent: Id,
    entries: &[Entry<'_>],
) -> Vec<NativeBlock> {
    let (first, header) = &entries[0];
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
    let (slice, header) = &entries[0];
    let mut block = if let Some(source) =
        tool::execution(ui, agent, *slice, header)
    {
        let reference = ToolRef {
            run: source.run,
            call: source.id.clone(),
        };
        tool_card(ui, reference, Arc::new(Vec::new()), Some(source))
    } else {
        let call = tool::call(ui, *slice);
        let mut lines = vec![Line::styled(
            call.map_or_else(
                || "工具结果 · 工具信息不可用".into(),
                |call| format!("TOOL {}", safe(&call.name)),
            ),
            Style::group(ACCENT).add_modifier(Modifier::BOLD),
        )];
        if let Some(call) = call {
            lines.push(Line::styled(
                arguments(&call.arguments),
                Style::group(MUTED),
            ));
        }
        if entries.len() == 1
            && slice.body_offset == 0
            && slice.next.is_none()
            && slice.bytes.len() <= 4096
            && let Ok(content) = std::str::from_utf8(slice.bytes)
        {
            let preview = super::super::tool_preview::readable(content, true);
            lines.extend(preview.lines().take(8).map(|line| {
                Line::raw(safe(&line.chars().take(160).collect::<String>()))
            }));
        } else {
            lines.push(Line::raw("原始结果保存在历史记录中"));
        }
        card(lines, TOOL_BG)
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

//! 可见来源片段直接构造正文，历史页始终保持独立身份。
use super::*;
use crate::components::history_pages::View as HistoryView;

pub(super) fn blocks(
    ui: &Ui,
    view: HistoryView<'_>,
) -> Option<Vec<NativeBlock>> {
    match view {
        HistoryView::Memory => None,
        HistoryView::Loading => {
            Some(vec![text(styled_text("正在读取历史页…"))])
        }
        HistoryView::Empty => Some(vec![text(styled_text("暂无已确认历史"))]),
        HistoryView::Failed(error) => {
            Some(vec![text(styled_text(&format!("历史读取失败：{error}",)))])
        }
        HistoryView::Sources(slices, unseen) => {
            let mut blocks = Vec::new();
            for (slice, header) in slices {
                blocks.extend(source_blocks(ui, slice, header));
            }
            if unseen {
                blocks.push(text(styled_text("有新消息 · End 回到最新")));
            }
            Some(blocks)
        }
    }
}

fn source_blocks(
    ui: &Ui,
    slice: crate::history_pages::SourceSlice<'_>,
    header: magumu_session_api::history::HistoryPresentation,
) -> Vec<NativeBlock> {
    let content = match std::str::from_utf8(slice.bytes) {
        Ok(content) => content,
        Err(_) => {
            return vec![text(styled_text("历史页 UTF-8 编码无效"))];
        }
    };
    let title = if header.role == "tool" {
        format!("TOOL · {}", header.call_id.as_deref().unwrap_or("历史调用"))
    } else {
        header.role.to_uppercase()
    };
    let mut lines = vec![Line::styled(
        safe(&title),
        Style::group(ACCENT).add_modifier(Modifier::BOLD),
    )];
    let mut blocks = if header.role == "assistant" {
        let mut blocks = vec![text(lines)];
        blocks.extend(
            crate::render::markdown::ready(
                content,
                false,
                ui.diagram_cache_owner,
            )
            .iter()
            .cloned(),
        );
        blocks
    } else {
        let readable = (header.role == "tool"
            && slice.body_offset == 0
            && slice.next.is_none()
            && content.len() <= 4096)
            .then(|| super::super::tool_preview::readable(content, true));
        let content = readable.as_deref().unwrap_or(content);
        lines.extend(content.lines().map(|line| Line::raw(safe(line))));
        vec![card(
            lines,
            if header.role == "user" {
                USER_BG
            } else {
                TOOL_BG
            },
        )]
    };
    if header.call_count > 0 {
        blocks.push(text(styled_text(&format!(
            "工具调用：{} 项",
            header.call_count,
        ))));
    }
    if header.failed {
        blocks.push(text(styled_text("本条消息结束时发生错误")));
    }
    if slice.body_offset > 0 || slice.next.is_some() {
        blocks.push(text(vec![Line::styled(
            "当前为正文片段 · 向页首或页尾滚动继续阅读",
            Style::group(MUTED),
        )]));
    }
    blocks.push(text(vec![Line::raw("")]));
    blocks
}

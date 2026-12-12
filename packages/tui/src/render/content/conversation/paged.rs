//! 可见来源片段直接构造正文，历史页始终保持独立身份。
use super::*;
use crate::components::history_pages::View as HistoryView;

pub(super) fn blocks(
    ui: &Ui,
    view: HistoryView<'_>,
) -> Option<Vec<NativeBlock>> {
    let (slice, header) = match view {
        HistoryView::Memory => return None,
        HistoryView::Loading => {
            return Some(vec![text(styled_text("正在读取历史页…"))]);
        }
        HistoryView::Empty => {
            return Some(vec![text(styled_text("暂无已确认历史"))]);
        }
        HistoryView::Failed(error) => {
            return Some(vec![text(styled_text(&format!(
                "历史读取失败：{error}",
            )))]);
        }
        HistoryView::Source(slice, header) => (slice, header),
    };
    let content = match std::str::from_utf8(slice.bytes) {
        Ok(content) => content,
        Err(_) => {
            return Some(vec![text(styled_text("历史页 UTF-8 编码无效"))]);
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
    Some(blocks)
}

//! 顶底栏提供语义字段；左右对齐与裁切留给每个窗口的绘制几何
use super::*;
use crate::scene::text::Span;

fn span(text: String, group: &str) -> Span<'static> {
    Span::styled(text, Style::group(group))
}

fn row(fields: Vec<Span<'static>>, group: &str) -> Line<'static> {
    Line::from(fields).style(Style::group(group))
}

pub(super) fn build(ui: &Ui, kind: BufferKind) -> Projection {
    let lines = if kind == BufferKind::Header {
        header(ui)
    } else {
        status(ui)
    };
    Projection {
        blocks: vec![],
        lines,
        items: vec![],
        pages: vec![],
    }
}

fn header(ui: &Ui) -> Vec<Line<'static>> {
    let running = ui
        .snapshot
        .agents
        .values()
        .filter(|a| a.current.is_some())
        .count();
    let requests = ui
        .snapshot
        .interactions
        .values()
        .filter(|i| !i.expired && i.answer.is_none())
        .count();
    let tab = ui.desktop.active_tab().and_then(|id| ui.desktop.tab(id));
    vec![
        row(
            vec![
                span(" NEXT / AGENTS ".into(), "ui.mode"),
                span(
                    format!(" {} ", tab.map_or("无Tab", |t| t.name.as_str())),
                    "ui.topbar",
                ),
                span(
                    format!(" {running} running · {requests} requests "),
                    "ui.topbar",
                ),
            ],
            "ui.topbar",
        ),
        row(
            vec![span(
                ui.keymaps
                    .hint(&ui.input_state)
                    .unwrap_or_else(|| ui.message.clone()),
                "ui.topbar",
            )],
            "ui.topbar",
        ),
    ]
}

fn status(ui: &Ui) -> Vec<Line<'static>> {
    let agent = ui.agent();
    let approval = agent
        .map(|a| {
            format!(
                "YOLO {} · 自动规则 {}",
                if ui.snapshot.approval.yolo(a.id) {
                    "ON"
                } else {
                    "OFF"
                },
                ui.snapshot.approval.rule_count(a.id)
            )
        })
        .unwrap_or_else(|| "无agent".into());
    let middle = agent
        .map(|a| {
            format!(
                "{} · {}",
                a.model,
                a.workspace
                    .file_name()
                    .unwrap_or(a.workspace.as_os_str())
                    .to_string_lossy()
            )
        })
        .unwrap_or_else(|| "配置模型后开始".into());
    let latest = ui
        .focused_agent()
        .and_then(|agent| crate::ContextStatus::latest(&ui.snapshot, agent));
    let meter = ui
        .context_status
        .as_ref()
        .filter(|status| Some(status.agent) == ui.focused_agent())
        .or(latest.as_ref());
    let (label, group) = match meter {
        Some(status) if status.capacity > 0 => (
            format!(
                " 上下文 {}/{} {}%{} ",
                status.used,
                status.capacity,
                status.used.saturating_mul(100) / status.capacity,
                if status.used > status.input_budget {
                    " 超预算"
                } else {
                    ""
                }
            ),
            if status.used > status.input_budget {
                "diagnostic.error"
            } else {
                "ui.statusbar"
            },
        ),
        _ => (" 上下文未知 ".into(), "ui.statusbar"),
    };
    let detail = meter
        .map(|status| {
            format!(
                "{} · r{} · {}",
                status.source,
                status.revision,
                status
                    .parts
                    .iter()
                    .map(|part| format!("{}:{}", part.name, part.tokens))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        })
        .unwrap_or_else(|| cache_status(ui));
    let segments = if let Some(status) = meter {
        let origin = if status.source.starts_with("只读候选") {
            " 候选估算 "
        } else {
            " 请求估算 "
        };
        let mut fields = vec![
            span(format!(" {} ", cache_status(ui)), "ui.statusbar"),
            span(origin.into(), "ui.muted"),
        ];
        fields.extend(
            status
                .parts
                .iter()
                .map(|part| span(format!("▰{}:{} ", part.name, part.tokens), part.group())),
        );
        row(fields, "ui.statusbar")
    } else {
        row(
            vec![
                span(approval, "ui.statusbar"),
                span(String::new(), "ui.statusbar"),
                span(detail, "ui.statusbar"),
            ],
            "ui.statusbar",
        )
    };
    vec![
        row(
            vec![
                span(
                    format!(
                        " [{}] {} ",
                        ui.active_mode(),
                        agent.map_or("无agent", |a| a.name.as_str())
                    ),
                    "ui.mode",
                ),
                span(middle, "ui.statusbar"),
                span(label, group),
            ],
            "ui.statusbar",
        ),
        segments,
    ]
}

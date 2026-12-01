//! 顶底栏提供语义字段；左右对齐与裁切留给每个窗口的绘制几何
use super::*;
use crate::scene::text::Span;
use unicode_width::UnicodeWidthStr;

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
                span(format!(" MAGUMU {} ", ui.project_trust), "ui.mode"),
                span(
                    format!(
                        " {} ",
                        tab.map(|t| {
                            ui.defaults
                                .iter()
                                .position(|default| default.tab == t.id)
                                .map(|index| {
                                    ui.translation.label(
                                        [
                                            "agents-title",
                                            "tasks-title",
                                            "inbox-title",
                                            "runtime-title",
                                        ][index],
                                    )
                                })
                                .unwrap_or_else(|| t.name.clone())
                        })
                        .unwrap_or_else(|| ui.translation.label("no-tab"))
                    ),
                    "ui.topbar",
                ),
                span(
                    format!(
                        " {} ",
                        ui.translation.text(
                            "header-counts",
                            std::collections::BTreeMap::from([
                                (
                                    "running".into(),
                                    magumu_i18n::Argument::Number(running as f64)
                                ),
                                (
                                    "requests".into(),
                                    magumu_i18n::Argument::Number(requests as f64)
                                ),
                            ])
                        )
                    ),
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
            ui.translation.text(
                "approval-status",
                std::collections::BTreeMap::from([
                    (
                        "enabled".into(),
                        magumu_i18n::Argument::Text(
                            if ui.snapshot.approval.yolo(a.id) {
                                "ON"
                            } else {
                                "OFF"
                            }
                            .into(),
                        ),
                    ),
                    (
                        "count".into(),
                        magumu_i18n::Argument::Number(ui.snapshot.approval.rule_count(a.id) as f64),
                    ),
                ]),
            )
        })
        .unwrap_or_else(|| ui.translation.label("no-agent"));
    let middle = agent
        .map(|a| {
            format!(
                "{} · thinking {} · {}",
                a.model,
                magumu_agent::thinking::effective(&ui.snapshot, a.id)
                    .as_ref()
                    .map(magumu_agent::thinking::name)
                    .unwrap_or("model"),
                a.workspace
                    .file_name()
                    .unwrap_or(a.workspace.as_os_str())
                    .to_string_lossy()
            )
        })
        .unwrap_or_else(|| ui.translation.label("configure-model"));
    let latest = ui
        .focused_agent()
        .and_then(|agent| crate::ContextStatus::latest(&ui.snapshot, agent));
    let meter = ui
        .context_status
        .as_ref()
        .filter(|status| Some(status.agent) == ui.focused_agent())
        .or(latest.as_ref());
    let detail = meter
        .map(|status| {
            format!(
                "{} · r{} · {}",
                ui.translation.fields(
                    "context-estimated",
                    [("source", status.source.label(&ui.translation)),]
                ),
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
        let origin = format!(" {}", status.source.label(&ui.translation));
        let narrow = ui.last_area.width < 80;
        let cache = cache_status(ui);
        let mut fields = vec![span(" ".into(), "ui.statusbar")];
        if !narrow {
            fields.push(span(format!("{cache} · "), "ui.muted"));
        }
        fields.push(span(origin, "ui.muted"));
        // 总预算包含余量，而不是把已用部分放大成一根始终满格的组成条。
        // 窄屏的供应商缓存移至下一行，当前行优先保留完整轨道。
        let occupied = fields
            .iter()
            .map(|field| field.content.width())
            .sum::<usize>();
        let width = usize::from(ui.last_area.width)
            .saturating_sub(occupied + 2)
            .min(48);
        fields.push(span(" ".into(), "ui.statusbar"));
        fields.extend(super::context_meter::spans(status, width));
        fields.push(span(" ".into(), "ui.statusbar"));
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
        segments,
        row(
            vec![
                span(
                    format!(
                        " [{}] {} ",
                        crate::vim::status(ui),
                        agent
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| ui.translation.label("no-agent"))
                    ),
                    "ui.mode",
                ),
                span(
                    if ui.last_area.width < 80 && meter.is_some() {
                        cache_status(ui)
                    } else {
                        middle
                    },
                    "ui.statusbar",
                ),
                span(
                    agent
                        .map(|agent| format!(" {} ", ui.vcs_status.label(&agent.workspace)))
                        .unwrap_or_else(|| " VCS — ".into()),
                    "ui.mode",
                ),
            ],
            "ui.statusbar",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_percentage_distinguishes_missing_zero_and_real_usage() {
        use super::super::cache_percent;
        assert_eq!(cache_percent(Some(512), 1000), "51.2%");
        assert_eq!(cache_percent(Some(46080), 50227), "91.7%");
        assert_eq!(cache_percent(Some(0), 1000), "0.0%");
        assert_eq!(cache_percent(None, 1000), "—");
        assert_eq!(cache_percent(Some(0), 0), "—");
    }

    #[test]
    fn narrow_over_budget_status_matches_painted_cells() {
        use crate::context_status::{ContextPart, ContextStatus};
        use magumu_agent::{Agent, Snapshot};
        use ratatui::{Terminal, backend::TestBackend, layout::Rect};
        let mut snapshot = Snapshot::default();
        snapshot.agents.insert(
            1,
            Agent {
                backend: None,
                id: 1,
                name: "reader".into(),
                role: "reader".into(),
                model: "local".into(),
                workspace: "/tmp".into(),
                session: 1,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
        let mut ui = Ui::new(snapshot);
        ui.context_status = Some(ContextStatus {
            agent: 1,
            revision: 0,
            source: crate::ContextOrigin::Candidate,
            used: 1600,
            capacity: 2000,
            input_budget: 1500,
            output_reserve: 500,
            parts: vec![ContextPart {
                name: "System".into(),
                tokens: 1600,
            }],
        });
        for width in [48, 80, 120, 160] {
            crate::render::prepare(&mut ui, Rect::new(0, 0, width, 20));
            let lines = status(&ui);
            let fields = &lines[0].spans;
            let meter_start = fields
                .iter()
                .position(|field| field.content == "1")
                .expect("超预算轨道以106.7%开头");
            assert_eq!(fields[meter_start - 1].content, " ");
            assert_eq!(fields.last().unwrap().content, " ");
            let mut terminal = Terminal::new(TestBackend::new(width, 20)).unwrap();
            terminal
                .draw(|frame| crate::render::render(frame, &ui))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let text = buffer
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            let visible = text.replace(' ', "");
            assert!(visible.contains("106.7%"), "{width}: {text}");
            assert!(visible.contains("余0"), "{width}: {text}");
            assert!(visible.contains("超出100"), "{width}: {text}");
            assert!(visible.contains("缓存"), "{width}: {text}");
            assert!(!visible.contains("已用"), "{width}: {text}");
            assert!(!visible.contains("tokens"), "{width}: {text}");
            assert!(!visible.contains('▁'), "{width}: {text}");
            assert!(!visible.contains("分项"), "{width}: {text}");
            assert!(!visible.contains("System:"), "{width}: {text}");
            let error = crate::render::theme(&ui).style("diagnostic.error");
            assert!(
                buffer
                    .content
                    .iter()
                    .any(|cell| { cell.symbol() == "1" && Some(cell.fg) == error.fg })
            );
        }
    }

    #[test]
    fn mode_highlight_is_on_the_bottom_status_row() {
        let ui = Ui::new(magumu_agent::Snapshot::default());
        let lines = status(&ui);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].spans[0].content.contains("[edit]"));
        assert!(
            !lines[0]
                .spans
                .iter()
                .any(|span| span.content.contains("[edit]"))
        );
    }
}

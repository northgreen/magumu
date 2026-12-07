//! 指令清单的结构化展示；路径和摘要始终为普通数据，不解释Markdown
use magumu_run_controller::instructions::InstructionInventory;
use magumu_tui::components::{
    Document, DocumentLine, DocumentSpan, DocumentStyle,
};

fn line(text: String, group: &str) -> DocumentLine {
    DocumentLine {
        spans: vec![DocumentSpan {
            text,
            style: DocumentStyle::default(),
        }],
        style: DocumentStyle {
            groups: vec![group.into()],
            ..Default::default()
        },
        alignment: None,
    }
}

pub(super) fn build(
    info: InstructionInventory,
    previous: Option<u64>,
) -> Document {
    let loaded = info.sources.iter().filter(|s| s.status == "loaded").count();
    let mut lines = vec![line(
        format!(
            "指令 generation={} · {}个来源 · {}已载入",
            info.generation,
            info.sources.len(),
            loaded
        ),
        "ui.accent",
    )];
    if let Some(previous) = previous {
        lines.push(line(
            format!("已原子重载：{previous} → {}", info.generation),
            "diagnostic.info",
        ));
    }
    lines.push(line(format!("快照摘要 {}", info.digest), "ui.muted"));
    for (scope, title) in [
        ("global", "全局 AGENTS"),
        ("project", "项目 AGENTS"),
        ("append", "APPEND"),
    ] {
        lines.push(line(format!("\n{title}"), "ui.accent"));
        for source in info.sources.iter().filter(|s| s.scope == scope) {
            let group = match source.status.as_str() {
                "loaded" => "diagnostic.info",
                "failed" => "diagnostic.error",
                _ => "diagnostic.warning",
            };
            lines.push(line(
                format!("[{}] · {} bytes", source.status, source.bytes),
                group,
            ));
            lines.push(line(source.path.clone(), "ui.text"));
            lines.push(line(
                if source.digest.is_empty() {
                    "摘要：未读取（见来源状态）".into()
                } else {
                    format!("摘要 {}", source.digest)
                },
                "ui.muted",
            ));
        }
    }
    Document {
        lines,
        ..Default::default()
    }
}

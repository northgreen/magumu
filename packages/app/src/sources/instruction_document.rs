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
fn span(text: String, group: &str) -> DocumentSpan {
    DocumentSpan {
        text,
        style: DocumentStyle {
            groups: vec![group.into()],
            ..Default::default()
        },
    }
}

pub(super) fn build(
    info: InstructionInventory,
    previous: Option<u64>,
) -> Document {
    let loaded = info.sources.iter().filter(|s| s.status == "loaded").count();
    let mut lines = vec![line(
        format!(
            "指令版本 {} · {} 个来源 · {} 已载入",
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
        for source in info.sources.iter().filter(|s| s.scope == scope) {
            let group = match source.status.as_str() {
                "loaded" => "diagnostic.info",
                "failed" => "diagnostic.error",
                _ => "diagnostic.warning",
            };
            // 每个来源独立成段，标题、状态及大小保留各自语义。
            lines.push(line(String::new(), "ui.text"));
            lines.push(DocumentLine {
                spans: vec![
                    span(title.into(), "ui.title"),
                    span(format!(" · [{}]", source.status), group),
                    span(format!(" · {} bytes", source.bytes), "ui.muted"),
                ],
                style: DocumentStyle::default(),
                alignment: None,
            });
            lines.push(line(source.path.clone(), "ui.muted"));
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

#[cfg(test)]
mod tests {
    use super::*;
    use magumu_run_controller::instructions::InstructionSource;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn each_append_source_has_independent_semantic_header(
            count in 1usize..8, bytes in 0u64..100_000,
        ) {
            let inventory = InstructionInventory {
                generation: 4,
                digest: "frozen-snapshot".into(),
                sources: (0..count).map(|index| InstructionSource {
                    path: format!("/tmp/append-{index}.md"),
                    canonical_path: None,
                    scope: "append".into(),
                    status: "loaded".into(),
                    digest: format!("digest-{index}"),
                    bytes,
                }).collect(),
            };
            let document = build(inventory, None);
            let headers = document.lines.iter().filter(|line| {
                line.spans.first().is_some_and(|span| span.text == "APPEND")
            }).collect::<Vec<_>>();
            prop_assert_eq!(headers.len(), count);
            for header in headers {
                prop_assert_eq!(header.spans.len(), 3);
                prop_assert_eq!(&header.spans[0].style.groups, &["ui.title"]);
                prop_assert_eq!(&header.spans[1].style.groups,
                    &["diagnostic.info"]);
                prop_assert_eq!(&header.spans[2].style.groups, &["ui.muted"]);
                prop_assert!(header.spans[2].text.contains(&bytes.to_string()));
            }
            prop_assert_eq!(document.lines.len(), 2 + count * 4);
        }
    }
}

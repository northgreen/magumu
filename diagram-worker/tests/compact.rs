//! 真实worker的显示列几何验收，不以出现标签代替完整边框及箭头检查
use std::io::Write;
use std::process::{Command, Stdio};
use unicode_width::UnicodeWidthStr;

fn render(source: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_magumu-diagram-worker"))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("NEXT-DIAGRAM/1\n{source}").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    text.strip_prefix("NEXT-DIAGRAM/1\nOK\n")
        .unwrap_or_else(|| panic!("{source}\n{text}"))
        .into()
}

fn arrows(text: &str) -> usize {
    text.chars().filter(|c| "▲▼◀▶".contains(*c)).count()
}

#[test]
fn screenshot_labels_have_closed_multiline_decision_and_compact_grid() {
    let text = render(include_str!("fixtures/context_projection.mmd"));
    assert!(text.contains("固定两条："));
    assert!(text.contains("从 0 起拼原文"));
    assert!(text.contains("digest 匹配？"));
    assert_eq!(arrows(&text), 5, "合流共用目标箭头：{text}");
    assert!(text.contains('否') && text.contains('是'));
    let rows: Vec<_> = text.lines().collect();
    let border: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.contains('◇'))
        .collect();
    assert_eq!(border.len(), 2, "{text}");
    let left = border[0].1.split('◇').next().unwrap().width();
    let right = left + border[0].1.trim_start().width() - 1;
    for row in &rows[border[0].0 + 1..border[1].0] {
        let walls: Vec<_> = row
            .match_indices('│')
            .map(|(i, _)| row[..i].width())
            .collect();
        assert_eq!(walls, [left, right], "{row}");
    }
    assert!(rows.len() <= 37, "{text}");
    assert!(
        rows.iter().map(|s| s.width()).max().unwrap() <= 60,
        "{text}"
    );
}

#[test]
fn directions_splits_merges_cycles_and_subgraphs_keep_every_arrow() {
    for direction in ["TD", "BT", "LR", "RL"] {
        let source = format!(
            "flowchart {direction}\n A[开始] --> B{{判断}}\n \
             B -->|是| C[处理]\n B -->|否| D[跳过]\n \
             C --> E[结束]\n D --> E\n E --> A"
        );
        let text = render(&source);
        assert_eq!(arrows(&text), 5, "{direction}\n{text}");
        for label in ["开始", "判断", "处理", "跳过", "结束", "是", "否"]
        {
            assert!(text.contains(label), "missing {label}\n{text}");
        }
    }
    let text = render(
        "flowchart TD\n subgraph group[分组]\n A[开始] --> B{判断}\n \
         B --> A\n end\n B --> C[结束]",
    );
    assert_eq!(arrows(&text), 3, "{text}");
    assert!(text.contains("分组"));
    assert!(text.contains('╔') && text.contains('╝'));
    let nested = render(
        "flowchart TD\n subgraph outer[外层]\n direction LR\n \
         subgraph inner[内层]\n direction BT\n X[起点] --> Y[终点]\n \
         end\n Y --> Z{完成}\n end",
    );
    assert_eq!(arrows(&nested), 2, "{nested}");
    assert!(
        nested.contains("外层") && nested.contains("内层"),
        "{nested}"
    );
}

#[test]
fn complex_graphemes_and_source_collision_round_trip_across_backends() {
    for source in [
        "flowchart LR\n A[中文👩‍💻é𠀀\u{e000}] --> B[结束]",
        "sequenceDiagram\n Alice->>Bob: 中文👩‍💻é𠀀\u{e000}",
        "mindmap\n root((中文👩‍💻é𠀀\u{e000}))\n  branch",
        "classDiagram\n class A[\"中文👩‍💻é𠀀\u{e000}\"]",
        "classDiagram\n class 中文👩‍💻é𠀀\u{e000}",
        "stateDiagram-v2\n state \"中文👩‍💻é𠀀\u{e000}\" as A\n [*] --> A",
        "erDiagram\n CUSTOMER ||--o{ ORDER : 中文👩‍💻é𠀀\u{e000}",
        "gitGraph\n commit id: \"中文👩‍💻é𠀀\u{e000}\"",
    ] {
        let text = render(source);
        for glyph in ["中文", "👩‍💻", "é", "𠀀", "\u{e000}"] {
            assert!(text.contains(glyph), "missing {glyph}: {text}");
        }
    }
}

#[test]
fn explicit_breaks_and_long_labels_remain_inside_complete_frames() {
    let text = render(
        "flowchart TD\n \
         A{第一行<br/>第二行<br/>abcdefghijklmnopqrstuvwxyz0123456789} \
         --> B[完成]",
    );
    assert!(text.contains("第一行") && text.contains("第二行"), "{text}");
    assert!(text.contains("abcdefghijklmnopqrstuvwxyz0123"), "{text}");
    assert!(text.contains("456789"), "{text}");
    assert_eq!(arrows(&text), 1);
}

#[test]
fn special_shapes_keep_the_complete_upstream_path() {
    let text = render("flowchart TD\n A((中文)) --> B[完成👩‍💻é]");
    assert!(text.contains("中文") && text.contains("完成👩‍💻é"), "{text}");
    assert_eq!(arrows(&text), 1, "{text}");
}

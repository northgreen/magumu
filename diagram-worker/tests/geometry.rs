//! 真实worker的标题保护、源端笔画及跨字素显示宽度回归。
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

#[test]
fn external_edges_preserve_ascii_and_wide_subgraph_titles() {
    for direction in ["TD", "BT", "LR", "RL"] {
        for title in ["Group", "a中文", "👩‍💻é"] {
            let source = format!(
                "flowchart {direction}\n subgraph g[{title}]\n \
                 A --> B\n end\n C --> A"
            );
            let text = render(&source);
            let title_row = text.lines().find(|s| s.contains(title)).unwrap();
            let bottom = text.lines().find(|s| s.contains('╚')).unwrap();
            assert!(title_row.contains('╔'), "{text}");
            assert!(title_row.contains('╗'), "{text}");
            assert_eq!(title_row.width(), bottom.width(), "{text}");
            assert_eq!(text.matches(title).count(), 1, "{text}");
            assert_eq!(text.chars().filter(|c| "▲▼◀▶".contains(*c)).count(), 2);
        }
    }
}

#[test]
fn reverse_direction_forks_retain_the_source_connection() {
    let bt = render("flowchart BT\n A --> B\n A --> C");
    assert!(bt.contains("└───┬───┘"), "{bt}");
    let rl = render("flowchart RL\n A --> B\n A --> C");
    let row = rl.lines().find(|s| s.contains("│ A │")).unwrap();
    assert!(row.contains("├│ A │"), "{rl}");
}

#[test]
fn independently_directed_subgraph_forks_enter_each_target_normally() {
    for outer in ["TD", "BT", "LR", "RL"] {
        for (inner, arrow) in
            [("TD", '▼'), ("BT", '▲'), ("LR", '▶'), ("RL", '◀')]
        {
            let source = format!(
                "flowchart {outer}\n subgraph g[Group]\n \
                 direction {inner}\n A --> B\n A --> C\n end"
            );
            let text = render(&source);
            let arrows: Vec<_> =
                text.chars().filter(|c| "▲▼◀▶".contains(*c)).collect();
            assert_eq!(arrows, [arrow, arrow], "{outer}/{inner}\n{text}");
        }
    }
}

#[test]
fn contextual_ligatures_do_not_overwrite_the_node_wall() {
    let text = render("flowchart LR\n A[لالا] --> B[X]");
    let border = text.lines().find(|s| s.contains('┌')).unwrap();
    let label = text.lines().find(|s| s.contains("لالا")).unwrap();
    assert_eq!(label.width(), border.width(), "{text}");
    assert!(label.contains("لالا │"), "{text}");
}

#[test]
fn multiline_edge_labels_keep_rows_and_arrow() {
    for direction in ["TD", "BT", "LR", "RL"] {
        let text = render(&format!(
            "flowchart {direction}\n A -->|第一行<br/>第二行| B"
        ));
        let rows: Vec<_> = text.lines().collect();
        let first = rows.iter().position(|s| s.contains("第一行")).unwrap();
        let second = rows.iter().position(|s| s.contains("第二行")).unwrap();
        assert_eq!(second, first + 1, "{text}");
        assert_eq!(text.chars().filter(|c| "▲▼◀▶".contains(*c)).count(), 1);
    }
}

#[test]
fn compact_path_keeps_source_complexity_and_exact_grid_budgets() {
    use magumu_diagram_worker::{Failure, Options, Request, render_in_worker};
    let source = include_str!("fixtures/context_projection.mmd");
    let mut request = Request {
        source: source.into(),
        generation: 1,
        options: Options::default(),
    };
    let complete = render_in_worker(&request);
    assert_eq!(complete.failure, None);
    assert_eq!((complete.columns, complete.rows.len()), (53, 34));
    for options in [
        Options {
            max_columns: 52,
            ..Options::default()
        },
        Options {
            max_rows: 33,
            ..Options::default()
        },
        Options {
            max_cells: 1801,
            ..Options::default()
        },
        Options {
            max_columns: 513,
            ..Options::default()
        },
        Options {
            max_rows: 513,
            ..Options::default()
        },
        Options {
            max_cells: 65_537,
            ..Options::default()
        },
        Options {
            timeout_ms: 1001,
            ..Options::default()
        },
    ] {
        request.options = options;
        let reply = render_in_worker(&request);
        assert_eq!(reply.failure, Some(Failure::GridBudget));
        assert!(reply.rows.is_empty());
    }
    request.options = Options::default();
    for (source, failure) in [
        ("x".repeat(8193), Failure::SourceBudget),
        (
            format!("flowchart TD\n{}", "A-->B\n".repeat(100)),
            Failure::ComplexityBudget,
        ),
        ("flowchart TD\n A[\u{200b}]".into(), Failure::InvalidSource),
    ] {
        request.source = source;
        let reply = render_in_worker(&request);
        assert_eq!(reply.failure, Some(failure));
        assert!(reply.rows.is_empty());
    }
}

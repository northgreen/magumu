//! 已接受分页结构的展示回归；续页坐标只相信结果本身。
use super::*;
use serde_json::{Value, json};

fn execution(output: Value) -> ExecutionView {
    ExecutionView {
        tool_session: None,
        tool_generation: 1,
        approval: None,
        id: "page".into(),
        run: 4,
        agent: 1,
        name: "fs.read".into(),
        arguments: json!({"path": "a.rs", "cursor": {"line": 72}}),
        state: "finished".into(),
        output: Some(output),
        error: None,
        progress: String::new(),
        started_ms: 0,
        finished_ms: Some(1),
    }
}

fn rendered(output: Value) -> String {
    defaults::project(&execution(output), true, highlight::code)
        .into_iter()
        .flat_map(|line| line.spans.into_iter().map(|span| span.content))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn read_cursor_uses_actual_line_and_fragment_and_exposes_next() {
    let text = rendered(json!({
        "text": "续片\n下一行", "start_line": 72,
        "start_line_byte": 4096, "complete": false,
        "next": {"line": 73, "byte": 9000}
    }));
    assert!(text.contains("   72 │"), "{text}");
    assert!(text.contains("   73 │"), "{text}");
    assert!(text.contains("行内字节偏移 4096"));
    assert!(text.contains("分页未完成"));
    assert!(text.contains("next {"));
}

#[test]
fn legacy_unknown_completeness_is_explicit() {
    let text = rendered(json!({"text": "old", "start_line": 18}));
    assert!(text.contains("   18 │"));
    assert!(text.contains("完整性未知"));
    assert!(!text.contains("范围已完整"));
}

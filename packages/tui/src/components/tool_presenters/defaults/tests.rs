//! 内置展示只投影已返回的工具数据，不读取磁盘或改写原调用
use super::*;
fn source(name: &str) -> ToolExecution {
    ToolExecution {
        tool_session: None,
        tool_generation: 1,
        approval: None,
        id: "call".into(),
        run: 1,
        agent: 2,
        name: name.into(),
        arguments: serde_json::json!({}),
        state: "Completed".into(),
        output: None,
        error: None,
        progress: String::new(),
        started_ms: 1,
        finished_ms: Some(2),
    }
}
fn text(blocks: &[NativeBlock]) -> String {
    blocks
        .iter()
        .flat_map(NativeBlock::source_lines)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}
#[test]
fn file_read_fallback_numbers_returned_text_without_reading_disk() {
    let mut source = source("fs.read");
    source.arguments =
        serde_json::json!({"path":"does-not-exist.rs","start_line":51});
    source.output =
        Some(serde_json::json!({"content":"fn main() { let n = 42; }\n"}));
    let blocks = project(&source, false);
    let value = text(&blocks);
    assert!(
        value.contains("does-not-exist.rs")
            && value.contains("51 │ fn main()")
            && value.contains("行 51–51")
    );
    assert!(value.contains("let n = 42"));
}

#[tokio::test]
async fn external_highlight_projection_retains_file_numbers_and_syntax_styles()
{
    let mut source = source("fs.read");
    source.arguments =
        serde_json::json!({"path":"does-not-exist.rs","start_line":51});
    source.output =
        Some(serde_json::json!({"content":"fn main() { let n = 42; }\n"}));
    let highlighter = magumu_syntax_engine::Highlighter::default();
    let document = magumu_tool_presenter::project_highlighted(
        magumu_tool_presenter::Request {
            version: 1,
            mode: Mode::Compact,
            content_version: "returned-source".into(),
            execution: wire::execution_view(&source).unwrap(),
        },
        move |code, language| highlighter.code(code, language),
    )
    .await
    .unwrap();
    let DocumentBlock::Text { lines } =
        document.blocks.into_iter().next().unwrap()
    else {
        panic!("file projection requires text");
    };
    let blocks = vec![NativeBlock {
        lines: lines
            .into_iter()
            .map(|line| line.native().unwrap())
            .collect::<Vec<_>>()
            .into(),
        ..Default::default()
    }];
    let value = text(&blocks);
    assert!(
        value.contains("does-not-exist.rs") && value.contains("51 │ fn main()")
    );
    assert!(value.contains("行 51–51"));
    // 完整颜色断言随实现迁到外置语法路径，宿主纯文本后备保持独立验收。
    let colors = blocks
        .iter()
        .flat_map(NativeBlock::source_lines)
        .flat_map(|line| &line.spans)
        .filter_map(|span| span.style.test_style().fg)
        .collect::<std::collections::HashSet<_>>();
    assert!(colors.len() > 2);
}
#[test]
fn patch_is_an_exact_read_only_diff_and_shows_missing_final_newline() {
    let mut source = source("fs.patch");
    source.arguments = serde_json::json!({
        "path": "file.rs",
        "expected": "unchanged\nold\ntail\n",
        "replacement": "unchanged\nnew\ntail",
    });
    source.output = Some(serde_json::json!({"written":true}));
    let before = source.clone();
    let output = text(&project(&source, false));
    for marker in [
        "修改已写入",
        "-old",
        "+new",
        "No newline at end of file",
        "@@",
    ] {
        assert!(output.contains(marker), "{output}");
    }
    assert_eq!(source, before);
}
#[test]
fn long_stdout_does_not_hide_stderr_and_compact_marks_folded_sections() {
    let mut source = source("process.exec");
    source.arguments = serde_json::json!({"command":"inspect"});
    source.output = Some(
        serde_json::json!({"exit_code":7,"stdout":"line\n".repeat(50),"stderr":"IMPORTANT_ERROR\n","truncated":true}),
    );
    let output = text(&project(&source, false));
    for marker in [
        "退出码 7",
        "STDOUT",
        "STDERR",
        "IMPORTANT_ERROR",
        "折叠 38 行",
        "输出已截断（超出显示长度限制）",
    ] {
        assert!(output.contains(marker), "{output}");
    }
    let detail = text(&project(&source, true));
    assert!(!detail.contains("折叠 38 行"));
}
#[test]
fn presenter_request_rejects_unknown_mode_version_and_fields() {
    let source = source("sample");
    use composition_compat::{ComponentValue, Value};
    let request = Request {
        version: 2,
        mode: Mode::Compact,
        content_version: "test-1".into(),
        execution: source,
    };
    assert!(request.validate().is_ok());
    let mut value = request.into_value().unwrap();
    let Value::Record { fields, .. } = &mut value else {
        panic!("request record")
    };
    let valid_mode = fields["mode"].clone();
    let Value::Variant { case, .. } = fields.get_mut("mode").unwrap() else {
        panic!("mode variant")
    };
    *case = "unknown".into();
    assert!(Request::from_value(value.clone()).is_err());
    let Value::Record { fields, .. } = &mut value else {
        unreachable!()
    };
    fields.insert("mode".into(), valid_mode);
    fields.insert("version".into(), Value::Unsigned(3));
    assert!(
        Request::from_value(value.clone())
            .unwrap()
            .validate()
            .is_err()
    );
    let Value::Record { fields, .. } = &mut value else {
        unreachable!()
    };
    fields.insert("version".into(), Value::Unsigned(2));
    fields.insert("extra".into(), Value::Bool(true));
    assert!(Request::from_value(value).is_err());
}

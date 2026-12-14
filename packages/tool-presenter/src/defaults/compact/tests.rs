use crate::document::DocumentBlock;
use crate::{ExecutionView, Mode, project_document};
use proptest::prelude::*;
use serde_json::{Value, json};

fn render(name: &str, args: Value, output: &Value, mode: Mode) -> String {
    let execution = ExecutionView {
        name: name.into(),
        arguments: args,
        output: Some(output.clone()),
        tool_session: None,
        tool_generation: 0,
        approval: None,
        id: "execution-secret".into(),
        run: 17,
        agent: 18,
        state: "finished".into(),
        error: None,
        progress: String::new(),
        started_ms: 0,
        finished_ms: Some(1),
    };
    let document = project_document(&execution, mode);
    let DocumentBlock::Text { lines } = &document.blocks[0] else {
        panic!("预期文本投影");
    };
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn history_messages_show_text_but_keep_metadata_in_detail() {
    let output = json!({"result":{"result":{
        "metadata":{"kind":"messages", "session":123,
            "messages":[{"role":"user", "call_id":null}]},
        "parts":[{"source":{"digest":1234},"offset":0,"total_chars":90}],
        "part":"content", "version":"revision-secret", "offset":0,
        "text":"第一行\n第二行", "total_chars":90,
        "complete":false, "next_offset":7
    }}});
    let compact = render("history.read", json!({}), &output, Mode::Compact);
    assert_eq!(
        compact,
        "历史消息 · 1 条 · 7/90 字符 · 尚有后续\n第一行\n第二行"
    );
    let detail = render("history.read", json!({}), &output, Mode::Detail);
    assert!(detail.contains("revision-secret"));
    assert!(detail.contains("next_offset"));
}

#[test]
fn history_audit_output_names_tool_and_part() {
    let output = json!({
        "metadata":{"kind":"tool_execution", "name":"fs.read",
            "call":"provider-call-secret"},
        "text":"hello", "part":"output", "total_chars":5, "complete":true
    });
    let compact = render("history.read", json!({}), &output, Mode::Compact);
    assert_eq!(compact, "历史工具 · fs.read · 输出 · 5/5 字符\nhello");
}

#[test]
fn context_decodes_nested_local_result_without_source_or_message_ids() {
    let pages = json!([
        {"source":{"part":"Message", "message":4321,"digest":2345},
            "ordinal":98,"text":json!({"role":"assistant",
                "content":"已检查代码", "call_id":"private-call"}).to_string(),
            "offset":0,"next_offset":null,"total_chars":54},
        {"source":{"part":{"Call":{"slot":1}},"message":4322},
            "text":json!({"name":"fs.list","id":"private-call",
                "arguments":{"path":"."}}).to_string()}
    ]);
    let output = json!({"ok":true,"result":{"result":{"page":{"Ok":{
        "pages":pages,"next_source":{"message":4323},"next_offset":0
    }}}}});
    let compact = render("ctx_expand", json!({}), &output, Mode::Compact);
    assert_eq!(
        compact,
        "恢复上下文 · 2 段 · 尚有后续\n1 · 消息\n已检查代码\n2 · 工具调用\nfs.list"
    );
    let detail = render("ctx_expand", json!({}), &output, Mode::Detail);
    assert!(detail.contains("private-call"));
    assert!(detail.contains("next_source"));
}

#[test]
fn context_handles_external_and_git_pages_with_correct_continuation() {
    let page = json!({"source":{"session":"archive"},"text":"预览正文"});
    let output = json!({"pages":[page.clone(),page.clone(),page.clone(),page],
        "text":"重复摘要", "next_source":null,"next_offset":null});
    let compact = render(
        "ctx_expand",
        json!({"verbose":false}),
        &output,
        Mode::Compact,
    );
    assert!(compact.contains("恢复上下文 · 4 段"));
    assert_eq!(compact.matches("预览正文").count(), 3);
    assert!(compact.contains("另有 1 段"));
    assert!(!compact.contains("尚有后续"));
    assert!(!compact.contains("重复摘要"));

    let output = json!({"source":{"session":"git_commit","message":"oid"},
        "text":json!({"oid":"oid","timestamp":17300,"text":"提交说明"})
            .to_string(), "next_offset":null});
    let compact = render("ctx_expand", json!({}), &output, Mode::Compact);
    assert_eq!(compact, "恢复提交档案\n提交说明");
}

#[test]
fn context_tool_messages_extract_body_from_the_inner_receipt() {
    let receipt = json!({"ok":true,"result":{"content":"工具正文",
        "next":{"cursor":"private-cursor"}}});
    let message = json!({"role":"tool","content":receipt.to_string(),
        "call_id":"private-call"});
    let output = json!({"page":{"Ok":{"pages":[{
        "source":{"part":"Message"},"text":message.to_string()
    }],"next_source":null,"next_offset":0}}});
    let compact = render("ctx_expand", json!({}), &output, Mode::Compact);
    assert_eq!(compact, "恢复上下文 · 1 段\n1 · 消息\n工具正文");
}

#[test]
fn context_partial_encoded_message_does_not_show_protocol_fragments() {
    let output = json!({"page":{"Ok":{"pages":[{
        "source":{"part":"Message"}, "text":"\"call_id\":\"partial-id",
        "next_offset":null,"offset":40,"total_chars":61
    }],"next_source":null,"next_offset":0}}});
    let compact = render("ctx_expand", json!({}), &output, Mode::Compact);
    assert!(compact.contains("此页无可预览正文"));
    assert!(!compact.contains("partial-id"));
}

#[test]
fn directory_empty_and_unrecognized_results_do_not_dump_json() {
    let output = json!({"entries":[]});
    let compact = render("fs.list", json!({}), &output, Mode::Compact);
    assert_eq!(compact, "目录 . · 0 项");
    let output = json!({"unexpected":"wire-secret"});
    let compact = render("fs.list", json!({}), &output, Mode::Compact);
    assert_eq!(compact, "无法生成预览 · F5 查看原始记录");
}

proptest! {
    #[test]
    fn directory_caps_entries_and_unicode_width(entries in 11usize..80) {
        let output = json!({"result":{"entries": (0..entries)
            .map(|index| format!("{index}-{}\n\t\u{1b}", "文".repeat(150)))
            .collect::<Vec<_>>()}});
        let compact = render("fs.list", json!({"path":"src\n\u{1b}"}),
            &output, Mode::Compact);
        prop_assert!(compact.starts_with("目录 src��"));
        prop_assert_eq!(compact.lines().count(), 12);
        prop_assert_eq!(compact.matches('•').count(), 10);
        prop_assert!(compact.lines().all(|line| line.chars().count() <= 123));
        let hidden = format!("另有 {} 项", entries - 10);
        prop_assert!(compact.contains(&hidden));
    }
}

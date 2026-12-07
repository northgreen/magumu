//! 验证 Markdown 可见内容、语法颜色及不可信 HTML 的安全显示
use super::*;
fn plain(lines: &[Line<'_>]) -> String {
    lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}
#[test]
fn inline_emphasis_lists_links_and_safe_html_are_rendered() {
    let lines = render(concat!(
        "# 标题\n\n**粗体** *斜体* ~~删除~~ `code` ",
        "[链接](https://example.invalid)\n\n- [x] 完成\n- [ ] 待做\n\n",
        "> 引用\n\n<script>unsafe</script>",
    ));
    let text = plain(&lines);
    for part in [
        "标题",
        "粗体",
        "斜体",
        "删除",
        "code",
        "https://example.invalid",
        "[✓]",
        "[ ]",
        "│ 引用",
        "<script>unsafe</script>",
    ] {
        assert!(text.contains(part), "missing {part}: {text}");
    }
    assert!(lines.iter().flat_map(|line| &line.spans).any(|span| {
        span.style
            .test_style()
            .add_modifier
            .contains(Modifier::ITALIC)
    }));
    assert!(lines.iter().flat_map(|line| &line.spans).any(|span| {
        span.style
            .test_style()
            .add_modifier
            .contains(Modifier::CROSSED_OUT)
    }));
}
#[test]
fn all_grammars_produce_token_colours_and_preserve_source() {
    for (language, source) in [
        ("rust", "fn main() { let n = 42; }"),
        ("lua", "local n = 42"),
        ("python", "def main(): return 42"),
        ("javascript", "const n = 42;"),
        ("typescript", "const n: number = 42;"),
        ("tsx", "const view = <div>42</div>;"),
        ("json", "{\"n\": 42}"),
        ("bash", "echo \"hello\" # comment"),
    ] {
        assert!(
            highlight::configuration(language).is_some(),
            "grammar/query mismatch: {language}"
        );
        use crate::components::document::LineExt;
        let lines = magumu_syntax_engine::code(source, language)
            .into_iter()
            .map(|line| line.native().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(plain(&lines), source);
        let styles = lines
            .iter()
            .flat_map(|line| &line.spans)
            .filter_map(|span| span.style.test_style().fg)
            .collect::<std::collections::HashSet<_>>();
        assert!(styles.len() > 1, "no token highlighting: {language}");
    }
}
#[test]
fn unfinished_fence_preserves_text_and_unknown_language_falls_back() {
    let source = "fn unfinished(\n  中文";
    let lines = render(&format!("```rust\n{source}"));
    assert!(plain(&lines).contains(source));
    assert_eq!(plain(&highlight::code(source, "unknown")), source);
}
#[test]
fn table_and_nested_lists_keep_all_cells_and_markers() {
    let text = plain(&render(
        "| name | value |\n| --- | --- |\n| alpha | beta |\n\n1. one\n   - nested\n2. two\n",
    ));
    for part in [
        "name",
        "value",
        "alpha",
        "beta",
        "1. one",
        "• nested",
        "2. two",
    ] {
        assert!(text.contains(part), "{text}");
    }
}
#[tokio::test]
async fn streaming_final_cache_matches_full_parse_and_tables_remain_width_independent()
 {
    let source = concat!(
        "中文\n===\n\n| key | value |\n| :--- | ---: |\n",
        "| alpha | beta gamma delta |\n\n```rust\n",
        "fn main() { println!(\"done\"); }\n```\n\n**complete**\n",
    );
    for (index, _) in source.char_indices().step_by(7) {
        prepare(vec![Source {
            owner: 0,
            text: source[..index].into(),
            live: true,
            run: Some(987654),
        }])
        .await
        .unwrap();
    }
    let _prepared = prepare(vec![Source {
        owner: 0,
        text: source.into(),
        live: false,
        run: Some(987654),
    }])
    .await
    .unwrap();
    let ready = ready(source, false, 0);
    assert_eq!(*ready, render_mode(source, false));
    let table = ready.iter().find(|block| block.table.is_some()).unwrap();
    let narrow = super::super::blocks::layout_block(table, 8);
    let wide = super::super::blocks::layout_block(table, 70);
    assert!(narrow.iter().any(|line| line.to_string().contains(':')));
    assert!(wide.iter().any(|line| line.to_string().contains('│')));
    assert!(narrow.len() > wide.len());
    assert!(
        ready
            .iter()
            .flat_map(|block| block.source_lines())
            .flat_map(|line| &line.spans)
            .any(|span| span.content.contains("中文")
                && span
                    .style
                    .test_style()
                    .add_modifier
                    .contains(Modifier::BOLD))
    );
}

//! 外置 grammar 保持完整正文与原语义组，宿主协议不包含 Tree-sitter 类型。
use magumu_syntax_engine::{code, configuration, stream};

#[test]
fn eight_grammars_are_compiled_and_rust_preserves_original_text() {
    for language in [
        "rust",
        "lua",
        "python",
        "javascript",
        "typescript",
        "tsx",
        "json",
        "bash",
    ] {
        assert!(configuration(language).is_some(), "{language}");
    }
    let source = "fn main() { let value = 42; }";
    let lines = code(source, "rust");
    let plain: String = lines
        .iter()
        .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
        .collect();
    assert_eq!(plain, source);
    assert!(lines.iter().flat_map(|line| &line.spans).any(|span| {
        span.style
            .groups
            .iter()
            .any(|group| group == "syntax.keyword")
    }));
    assert!(!stream(source, "rust").is_empty());
}

#[test]
fn unknown_languages_and_budget_excess_keep_complete_text() {
    let source = "unknown syntax remains original";
    let lines = code(source, "unknown");
    assert_eq!(lines[0].spans[0].text, source);
    let large = "a".repeat(65_537);
    assert_eq!(code(&large, "rust")[0].spans[0].text, large);
}

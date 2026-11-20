//! 静态grammar与query的Tree-sitter高亮；未知语言与预算外源码原样保留
use super::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
};
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};
const CAPTURES: &[&str] = &[
    "keyword",
    "string",
    "comment",
    "function",
    "type",
    "number",
    "constant",
    "operator",
    "property",
    "variable",
    "punctuation",
];
#[derive(Default)]
struct Engine {
    highlighter: Highlighter,
    configurations: BTreeMap<&'static str, Option<HighlightConfiguration>>,
    cache: VecDeque<(&'static str, String, Vec<Line<'static>>)>,
}
thread_local! { static ENGINE:RefCell<Engine>=RefCell::new(Engine::default()); }
fn language(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Some("rust"),
        "lua" => Some("lua"),
        "python" | "py" => Some("python"),
        "javascript" | "js" | "jsx" => Some("javascript"),
        "typescript" | "ts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "json" | "jsonc" => Some("json"),
        "bash" | "sh" | "shell" => Some("bash"),
        _ => None,
    }
}
pub(super) fn configuration(name: &str) -> Option<HighlightConfiguration> {
    macro_rules! config {
        ($language:expr,$query:expr) => {
            HighlightConfiguration::new($language.into(), name, $query, "", "").ok()
        };
    }
    let mut config = match name {
        "rust" => config!(
            tree_sitter_rust::LANGUAGE,
            tree_sitter_rust::HIGHLIGHTS_QUERY
        ),
        "lua" => config!(tree_sitter_lua::LANGUAGE, tree_sitter_lua::HIGHLIGHTS_QUERY),
        "python" => config!(
            tree_sitter_python::LANGUAGE,
            tree_sitter_python::HIGHLIGHTS_QUERY
        ),
        "javascript" => config!(
            tree_sitter_javascript::LANGUAGE,
            tree_sitter_javascript::HIGHLIGHT_QUERY
        ),
        "typescript" => config!(
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            &format!(
                "{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            )
        ),
        "tsx" => config!(
            tree_sitter_typescript::LANGUAGE_TSX,
            &format!(
                "{}\n{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            )
        ),
        "json" => config!(
            tree_sitter_json::LANGUAGE,
            tree_sitter_json::HIGHLIGHTS_QUERY
        ),
        "bash" => config!(
            tree_sitter_bash::LANGUAGE,
            tree_sitter_bash::HIGHLIGHT_QUERY
        ),
        _ => None,
    }?;
    config.configure(CAPTURES);
    Some(config)
}
fn capture_style(index: usize) -> Style {
    let color = match CAPTURES[index] {
        "keyword" => Color::Rgb(198, 160, 222),
        "string" => Color::Rgb(165, 203, 146),
        "comment" => MUTED,
        "function" => Color::Rgb(123, 191, 218),
        "type" => Color::Rgb(227, 195, 128),
        "number" | "constant" => Color::Rgb(225, 165, 120),
        "property" => ACCENT,
        _ => INK,
    };
    Style::default().fg(color)
}
pub(super) fn code(source: &str, name: &str) -> Vec<Line<'static>> {
    let plain = || {
        source
            .lines()
            .map(|line| Line::styled(safe(line), Style::default().fg(Color::Rgb(193, 199, 155))))
            .collect()
    };
    let Some(name) = language(name) else {
        return plain();
    };
    // 一次代码块最多64KiB；超出只降级着色，不能裁掉源码或阻塞输入线程长时间解析
    if source.len() > 65_536 {
        return plain();
    }
    ENGINE.with(|engine| {
        let mut engine = engine.borrow_mut();
        if let Some((_, _, lines)) = engine
            .cache
            .iter()
            .find(|(language, input, _)| *language == name && input == source)
        {
            return lines.clone();
        }
        let Engine {
            highlighter,
            configurations,
            ..
        } = &mut *engine;
        let Some(config) = configurations
            .entry(name)
            .or_insert_with(|| configuration(name))
            .as_ref()
        else {
            return plain();
        };
        let Ok(events) = highlighter.highlight(config, source.as_bytes(), None, None, |_| None)
        else {
            return plain();
        };
        let mut lines = vec![Line::default()];
        let mut styles = Vec::new();
        for event in events {
            match event {
                Ok(HighlightEvent::HighlightStart(index)) => styles.push(capture_style(index.0)),
                Ok(HighlightEvent::HighlightEnd) => {
                    styles.pop();
                }
                Ok(HighlightEvent::Source { start, end }) => append(
                    &mut lines,
                    &source[start..end],
                    styles.last().copied().unwrap_or_default(),
                ),
                Err(_) => return plain(),
            }
        }
        if source.ends_with('\n') && lines.last().is_some_and(|line| line.spans.is_empty()) {
            lines.pop();
        }
        if engine.cache.len() == 16 {
            engine.cache.pop_front();
        }
        engine
            .cache
            .push_back((name, source.to_owned(), lines.clone()));
        lines
    })
}
fn append(lines: &mut Vec<Line<'static>>, text: &str, style: Style) {
    for (index, part) in text.split('\n').enumerate() {
        if index > 0 {
            lines.push(Line::default());
        }
        if !part.is_empty() {
            lines
                .last_mut()
                .unwrap()
                .spans
                .push(Span::styled(safe(part), style));
        }
    }
}

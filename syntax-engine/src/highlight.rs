//! 静态grammar与query的Tree-sitter高亮；未知语言与预算外源码原样保留
use crate::{
    safe,
    text::{Line, Span, Style},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    sync::{Mutex, OnceLock},
};
use tree_sitter_highlight::{
    HighlightConfiguration, HighlightEvent, Highlighter,
};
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
pub(crate) struct Engine {
    highlighter: Highlighter,
    configurations: BTreeMap<&'static str, Option<HighlightConfiguration>>,
    cache: VecDeque<(&'static str, String, Vec<Line<'static>>)>,
    streams: VecDeque<Stream>,
}
#[derive(Clone)]
struct Stream {
    language: String,
    source: String,
    lines: Vec<Line<'static>>,
}
static ENGINE: OnceLock<Mutex<RefCell<Engine>>> = OnceLock::new();
// Highlighter有可变内部状态，计算池调用在此短期独占整个引擎；闭包只做同步CPU工作。
// 不能持此锁等待组件或Ui，否则会让语法着色把异步准备队列互相阻塞。
fn with_engine<T>(handler: impl FnOnce(&RefCell<Engine>) -> T) -> T {
    let guard = ENGINE
        .get_or_init(|| Mutex::new(RefCell::new(Engine::default())))
        .lock()
        .expect("highlight engine");
    handler(&guard)
}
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
            HighlightConfiguration::new($language.into(), name, $query, "", "")
                .ok()
        };
    }
    let mut config = match name {
        "rust" => config!(
            tree_sitter_rust::LANGUAGE,
            tree_sitter_rust::HIGHLIGHTS_QUERY
        ),
        "lua" => config!(
            tree_sitter_lua::LANGUAGE,
            tree_sitter_lua::HIGHLIGHTS_QUERY
        ),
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
    Style::group(format!("syntax.{}", CAPTURES[index]))
}
pub(super) fn code(source: &str, name: &str) -> Vec<Line<'static>> {
    with_engine(|engine| code_with(engine, source, name))
}
pub(crate) fn code_with(
    engine: &RefCell<Engine>,
    source: &str,
    name: &str,
) -> Vec<Line<'static>> {
    let plain = || {
        source
            .lines()
            .map(|line| Line::styled(safe(line), Style::group("syntax.plain")))
            .collect()
    };
    let Some(name) = language(name) else {
        return plain();
    };
    // 一次代码块最多64KiB；超出只降级着色，不能裁掉源码或阻塞输入线程长时间解析
    if source.len() > magumu_tool_presenter::syntax::MAX_SOURCE_BYTES {
        return plain();
    }
    {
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
            // None也是已尝试的grammar/query结果，避免每次投影重复编译坏配置。
            return plain();
        };
        crate::record_highlight();
        let Ok(events) = highlighter.highlight(
            config,
            source.as_bytes(),
            None,
            None,
            |_| None,
        ) else {
            return plain();
        };
        let mut lines = vec![Line::default()];
        let mut styles = Vec::new();
        for event in events {
            match event {
                Ok(HighlightEvent::HighlightStart(index)) => {
                    styles.push(capture_style(index.0))
                }
                Ok(HighlightEvent::HighlightEnd) => {
                    styles.pop();
                }
                Ok(HighlightEvent::Source { start, end }) => append(
                    &mut lines,
                    &source[start..end],
                    styles.last().cloned().unwrap_or_default(),
                ),
                Err(_) => return plain(),
            }
        }
        if source.ends_with('\n')
            && lines.last().is_some_and(|line| line.spans.is_empty())
        {
            lines.pop();
        }
        if engine.cache.len() == 16 {
            engine.cache.pop_front();
        }
        engine
            .cache
            .push_back((name, source.to_owned(), lines.clone()));
        lines
    }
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
                .push(Span::styled(safe(part), style.clone()));
        }
    }
}

/// 流式着色是临时视图：追加只重新着色尾部32行，闭合代码块始终重新做完整语义校验
/// 不把临时颜色写入历史，也不把字符串/注释边界尚未闭合的着色当作最终结果
pub(super) fn stream(source: &str, name: &str) -> Vec<Line<'static>> {
    with_engine(|engine| stream_with(engine, source, name))
}
pub(crate) fn stream_with(
    engine: &RefCell<Engine>,
    source: &str,
    name: &str,
) -> Vec<Line<'static>> {
    let previous = engine
        .borrow()
        .streams
        .iter()
        .rev()
        .find(|entry| {
            entry.language == name && source.starts_with(&entry.source)
        })
        .cloned();
    if let Some(previous) = &previous
        && previous.source == source
    {
        return previous.lines.clone();
    }
    let mut lines = if let Some(previous) = previous {
        let offset = previous
            .source
            .rmatch_indices('\n')
            .nth(32)
            .map_or(0, |(offset, _)| offset + 1);
        let prefix = previous.source[..offset].lines().count();
        let mut lines =
            previous.lines[..prefix.min(previous.lines.len())].to_vec();
        lines.extend(code_with(engine, &source[offset..], name));
        lines
    } else {
        code_with(engine, source, name)
    };
    if source.ends_with('\n')
        && lines.last().is_some_and(|line| line.spans.is_empty())
    {
        lines.pop();
    }
    if source.len() <= 1_048_576 {
        let mut engine = engine.borrow_mut();
        engine.streams.retain(|entry| entry.language != name);
        if engine.streams.len() >= 4 {
            engine.streams.pop_front();
        }
        engine.streams.push_back(Stream {
            language: name.into(),
            source: source.into(),
            lines: lines.clone(),
        });
    }
    lines
}

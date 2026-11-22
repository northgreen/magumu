//! CPU后端仅在准备池运行；输入先限额，结果再按真实显示列检查
use super::{BACKEND, Failure, Reply, Request, Row};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) const MAX_SOURCE: usize = 8192;
const MAX_STATEMENTS: usize = 64;
const MAX_TOKENS: usize = 512;

pub(super) fn validate(request: &Request) -> Result<(), Failure> {
    let source = &request.source;
    if source.len() > MAX_SOURCE {
        return Err(Failure::SourceBudget);
    }
    if unsafe_source(source) {
        return Err(Failure::UnsafeSource);
    }
    if complex_source(source) {
        return Err(Failure::ComplexityBudget);
    }
    if invalid_options(&request.options) {
        return Err(Failure::GridBudget);
    }
    if !supported_header(source) {
        return Err(Failure::Unsupported);
    }
    Ok(())
}
fn unsafe_source(source: &str) -> bool {
    let lower = source.to_lowercase();
    source
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
        || [
            "%%{",
            "click ",
            "href",
            "<script",
            "<img",
            "<a ",
            "javascript:",
            "https:",
            "http:",
        ]
        .iter()
        .any(|part| lower.contains(part))
}
fn complex_source(source: &str) -> bool {
    // 不推测节点数：语句/标点/词元的保守上界同时限制节点、边和嵌套输入
    source.lines().count() > MAX_STATEMENTS
        || source.split(';').count() > MAX_STATEMENTS
        || source.split_whitespace().count() > MAX_TOKENS
        || source
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|token| !token.is_empty())
            .count()
            > 64
        || source.matches("--").count() + source.matches("->").count() > 128
        || source.chars().filter(|c| "-{}[]()".contains(*c)).count() > 512
}
fn invalid_options(options: &super::Options) -> bool {
    options.max_columns == 0
        || options.max_columns > 512
        || options.max_rows == 0
        || options.max_rows > 512
        || options.max_cells == 0
        || options.max_cells > 65_536
        || options.timeout_ms == 0
        || options.timeout_ms > 1000
}
fn supported_header(source: &str) -> bool {
    let header = source.split_whitespace().next().unwrap_or("");
    [
        "flowchart",
        "graph",
        "sequenceDiagram",
        "classDiagram",
        "stateDiagram",
        "stateDiagram-v2",
        "erDiagram",
        "gitGraph",
        "mindmap",
    ]
    .contains(&header)
}

/// 上游使用字符画布，会丢ZWJ和组合字符；先变成ASCII占位，最后按显示列还原
/// 占位额外空白保留后端坐标，不能简单替换后让右侧连线左移
fn protect_graphemes(source: &str) -> (String, Vec<(String, String)>) {
    let mut encoded = String::new();
    let mut substitutions = Vec::new();
    let mut tokens = std::collections::BTreeMap::<String, String>::new();
    let mut nonce = 0;
    let mut graphemes = source.graphemes(true).peekable();
    while let Some(grapheme) = graphemes.next() {
        if grapheme.is_ascii() {
            encoded.push_str(grapheme);
            continue;
        }
        let mut run = grapheme.to_owned();
        while graphemes.peek().is_some_and(|next| !next.is_ascii()) {
            run.push_str(graphemes.next().expect("peeked grapheme"));
        }
        // 相同Unicode标识符必须复用占位，否则重复引用会变成不同节点
        if let Some(token) = tokens.get(&run) {
            encoded.push_str(token);
            continue;
        }
        let token = loop {
            let token = format!(
                "QZ{nonce:06}ZQ{}",
                "Z".repeat(run.width().saturating_sub(10))
            );
            nonce += 1;
            if !source.contains(&token) {
                break token;
            }
        };
        let replacement = format!("{run}{}", " ".repeat(token.len() - run.width()));
        tokens.insert(run, token.clone());
        encoded.push_str(&token);
        substitutions.push((token, replacement));
    }
    (encoded, substitutions)
}

pub(super) fn render(request: &Request) -> Reply {
    render_cancel(request, &tokio_util::sync::CancellationToken::new())
}
pub(super) fn render_cancel(
    request: &Request,
    cancel: &tokio_util::sync::CancellationToken,
) -> Reply {
    if let Err(failure) = validate(request) {
        return Reply::failed(request, failure, "Mermaid输入或预算不受支持，保留源码");
    }
    match super::process::run(request, cancel) {
        Ok(text) => validate_grid(request, text),
        Err(failure) => Reply::failed(request, failure, "Mermaid隔离后端失败，保留源码"),
    }
}

pub(super) fn render_in_worker(request: &Request) -> Reply {
    if let Err(failure) = validate(request) {
        return Reply::failed(request, failure, "Mermaid输入或预算不受支持，保留源码");
    }
    let now = std::time::Instant::now();
    let (encoded, substitutions) = protect_graphemes(&request.source);
    let result = std::panic::catch_unwind(|| super::diagnostics::render(&encoded));
    let mut text = match result {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => return Reply::failed(request, Failure::InvalidSource, "Mermaid语法无法布局"),
        Err(_) => return Reply::failed(request, Failure::Backend, "Mermaid后端布局失败"),
    };
    if now.elapsed().as_millis() > request.options.timeout_ms as u128 {
        return Reply::failed(request, Failure::Timeout, "Mermaid布局超时，保留源码");
    }
    for (token, replacement) in substitutions {
        text = text.replace(&token, &replacement);
    }
    validate_grid(request, text)
}

fn validate_grid(request: &Request, text: String) -> Reply {
    let rows: Vec<_> = text.lines().collect();
    let columns = rows.iter().map(|row| row.width()).max().unwrap_or(0);
    if rows.len() > request.options.max_rows as usize
        || columns > request.options.max_columns as usize
        || rows.len().saturating_mul(columns) > request.options.max_cells as usize
        || text.chars().any(|c| c.is_control() && c != '\n')
    {
        return Reply::failed(
            request,
            Failure::GridBudget,
            "Mermaid展开网格超出预算，保留源码",
        );
    }
    Reply {
        generation: request.generation,
        backend: BACKEND.into(),
        rows: rows
            .into_iter()
            .map(|text| Row {
                text: text.into(),
                group: "diagram.text".into(),
            })
            .collect(),
        columns: columns as u32,
        source_detail: false,
        failure: None,
        diagnostic: String::new(),
    }
}

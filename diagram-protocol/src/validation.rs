//! 布局前的有界输入准入和布局后的网格检查，均不调用渲染实现。
use super::{BACKEND, Failure, Options, Reply, Request, Row};
use unicode_width::UnicodeWidthStr;

/// 单次 Mermaid 原始源码的 UTF-8 字节上限。
pub const MAX_SOURCE: usize = 8192;

/// 检查源码字节、安全策略、复杂度、选项及头部，返回首个显式拒绝原因。
///
/// 只做布局前准入；语法解析属于外置布局模块。
pub fn validate(request: &Request) -> Result<(), Failure> {
    let source = &request.source;
    if source.len() > MAX_SOURCE {
        return Err(Failure::SourceBudget);
    }
    if unsafe_source(source) {
        return Err(Failure::UnsafeSource);
    }
    if super::complexity::exceeds_budget(source) {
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
fn invalid_options(options: &Options) -> bool {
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

/// 消费纯文本布局，按真实显示列、行数、单元格及控制字符检查后构造 Reply。
///
/// 网格越界时返回 GridBudget，保持原文并拒绝部分网格。
pub fn validate_grid(request: &Request, text: String) -> Reply {
    let rows: Vec<_> = text.lines().collect();
    let columns = rows.iter().map(|row| row.width()).max().unwrap_or(0);
    if rows.len() > request.options.max_rows as usize
        || columns > request.options.max_columns as usize
        || rows.len().saturating_mul(columns)
            > request.options.max_cells as usize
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

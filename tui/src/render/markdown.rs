//! Markdown只在内容准备阶段解析，不在render或滚动时调用；原文由业务历史完整保留
mod cache;
#[cfg(test)]
pub(crate) use cache::prepare_guarded;
#[cfg(test)]
mod diagram_tests;
mod highlight;
pub(crate) use highlight::prepare as prepare_syntax;
mod selection;
use super::safe;
use crate::components::document::{NativeBlock, NativeTable};
use crate::scene::text::{Line, Span, Style};
pub(crate) use cache::Prepared;
pub(crate) use cache::Source;
pub(crate) use cache::needs_renderer;
#[cfg(test)]
pub(crate) use cache::prepare;
pub(crate) use cache::prepare_renderer;
pub(crate) use cache::prepare_syntax as prepare_with_syntax;
pub(crate) use cache::ready;
pub(crate) use cache::select_syntax;
pub(crate) use cache::{release_owner, usage};
/// 每个Desktop独立缓存身份，隔离相同BindingId来自不同Runtime的renderer结果
pub(crate) fn new_owner() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
pub(crate) fn invalidate_diagrams() {
    cache::select_backend("invalidated".into());
}
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::Modifier;

#[derive(Default)]
struct Formatter {
    raw: std::sync::Arc<str>,
    event_range: std::ops::Range<usize>,
    line_range: Option<std::ops::Range<usize>>,
    code_range: std::ops::Range<usize>,
    lines: Vec<Line<'static>>,
    blocks: Vec<NativeBlock>,
    spans: Vec<Span<'static>>,
    styles: Vec<Style>,
    lists: Vec<Option<u64>>,
    item_prefix: Option<String>,
    quote: usize,
    link: Vec<String>,
    code: Option<(String, String)>,
    table: Option<TableBuilder>,
    live: bool,
    code_closed: bool,
    diagrams: Option<
        std::sync::Arc<
            std::collections::BTreeMap<String, crate::diagram::Reply>,
        >,
    >,
}
#[derive(Default)]
struct TableBuilder {
    alignments: Vec<pulldown_cmark::Alignment>,
    headings: Vec<Line<'static>>,
    rows: Vec<Vec<Line<'static>>>,
    cells: Vec<Line<'static>>,
}
/// CommonMark加表格/任务列表/删除线；HTML和图片仅显示安全文本，不请求网络或执行控制串
#[cfg(test)]
pub(crate) fn render(source: &str) -> Vec<Line<'static>> {
    render_mode(source, false)
        .iter()
        .flat_map(|block| super::blocks::layout_block(block, 80))
        .collect()
}
fn render_mode(source: &str, live: bool) -> Vec<NativeBlock> {
    render_diagrams(source, live, None)
}
fn render_diagrams(
    source: &str,
    live: bool,
    diagrams: Option<
        std::sync::Arc<
            std::collections::BTreeMap<String, crate::diagram::Reply>,
        >,
    >,
) -> Vec<NativeBlock> {
    crate::scene::statistics::markdown();
    let mut formatter = Formatter {
        diagrams,
        raw: std::sync::Arc::from(source),
        ..Default::default()
    };
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH;
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        formatter.event_range = range.clone();
        if matches!(&event, Event::Start(Tag::CodeBlock(_))) {
            formatter.code_range = range.clone();
        }
        if let Event::Start(Tag::Table(columns)) = &event
            && columns.len() > 32
        {
            return vec![NativeBlock {
                lines: source
                    .lines()
                    .map(|line| Line::raw(safe(line)))
                    .collect::<Vec<_>>()
                    .into(),
                ..Default::default()
            }];
        }
        if matches!(event, Event::End(TagEnd::CodeBlock)) {
            formatter.code_closed = fence_closed(&source[range]);
            formatter.live = live && !formatter.code_closed;
        }
        formatter.event(event);
    }
    formatter.flush();
    formatter.flush_block();
    formatter.blocks
}
/// 围栏字符和长度必须匹配，代码正文中的另一种围栏不能触发布局
fn fence_closed(source: &str) -> bool {
    let mut lines = source.lines();
    let first = lines.next().unwrap_or("").trim_start();
    let Some(marker @ ('`' | '~')) = first.chars().next() else {
        return false;
    };
    let count = first.chars().take_while(|c| *c == marker).count();
    if count < 3 {
        return false;
    }
    let last = lines.last().unwrap_or("").trim();
    last.chars().count() >= count && last.chars().all(|c| c == marker)
}
impl Formatter {
    fn flush_block(&mut self) {
        if !self.lines.is_empty() {
            self.blocks.push(NativeBlock {
                lines: std::mem::take(&mut self.lines).into(),
                ..Default::default()
            });
        }
    }
    fn style(&self) -> Style {
        self.styles
            .iter()
            .fold(Style::group("ui.text"), |style, next| {
                style.patch(next.clone())
            })
    }
    fn push(&mut self, text: &str) {
        self.touch_source();
        let style = self.style();
        self.spans.push(Span::styled(safe(text), style));
    }
    fn flush(&mut self) {
        if self.spans.is_empty() {
            return;
        }
        let mut spans = Vec::new();
        if self.quote > 0 {
            spans.push(Span::styled(
                "│ ".repeat(self.quote),
                Style::group("ui.muted"),
            ));
        }
        if let Some(prefix) = self.item_prefix.take() {
            spans.push(Span::styled(prefix, Style::group("ui.accent")));
        } else if !self.lists.is_empty() {
            spans.push(Span::raw("  ".repeat(self.lists.len())));
        }
        spans.append(&mut self.spans);
        let mut line = Line::from(spans);
        if let Some(range) = self.line_range.take() {
            line.raw_source = Some(crate::scene::text::RawSource {
                text: self.raw.clone(),
                range,
            });
        }
        self.lines.push(line);
    }
    fn gap(&mut self) {
        self.flush();
        if self.lines.last().is_some_and(|line| !line.spans.is_empty()) {
            self.lines.push(Line::default());
        }
    }
    fn event(&mut self, event: Event<'_>) {
        if let Some((_, source)) = &mut self.code {
            if let Event::Text(text) = event {
                source.push_str(&text);
                return;
            }
            if matches!(event, Event::End(TagEnd::CodeBlock)) {
                let (language, source) = self.code.take().unwrap();
                if language.eq_ignore_ascii_case("mermaid") {
                    self.flush_block();
                    let prepared =
                        self.diagrams.as_ref().and_then(|map| map.get(&source));
                    self.blocks.extend(crate::diagram::markdown_reply(
                        &source,
                        self.code_closed,
                        prepared,
                    ));
                    return;
                }
                let mut title = Line::styled(
                    format!(
                        "┌ {}",
                        if language.is_empty() {
                            "code"
                        } else {
                            &language
                        }
                    ),
                    Style::group("ui.muted"),
                );
                title.copy_range = Some(0..0);
                self.lines.push(title);
                let mut code = if self.live {
                    highlight::stream(&source, &language)
                } else {
                    highlight::code(&source, &language)
                };
                self.bind_code_source(&mut code);
                self.lines.extend(code);
                let mut end = Line::styled("└", Style::group("ui.muted"));
                end.copy_range = Some(0..0);
                self.lines.push(end);
                self.gap();
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.push(&text)
            }
            Event::Code(text) => {
                self.touch_source();
                self.spans.push(Span::styled(
                    safe(&text),
                    self.style().patch(Style::group("markdown.code")),
                ));
            }
            // 终端保留源换行，既便于阅读流式日志，也避免长段落被拼成单条巨型逻辑行
            Event::SoftBreak | Event::HardBreak => self.flush(),
            Event::Rule => {
                self.gap();
                self.lines.push(Line::styled(
                    "────────────────",
                    Style::group("ui.muted"),
                ));
                self.gap();
            }
            Event::TaskListMarker(done) => {
                self.push(if done { "[✓] " } else { "[ ] " })
            }
            Event::FootnoteReference(label) => self.push(&format!("[{label}]")),
            _ => {}
        }
    }
    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { .. } => {
                self.gap();
                self.styles.push(Style::group("markdown.heading"));
            }
            Tag::Strong => self
                .styles
                .push(Style::default().add_modifier(Modifier::BOLD)),
            Tag::Emphasis => self
                .styles
                .push(Style::default().add_modifier(Modifier::ITALIC)),
            Tag::Strikethrough => self
                .styles
                .push(Style::default().add_modifier(Modifier::CROSSED_OUT)),
            Tag::BlockQuote(_) => {
                self.flush();
                self.quote += 1;
            }
            Tag::List(start) => {
                self.flush();
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush();
                let indent = "  ".repeat(self.lists.len().saturating_sub(1));
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{number}. ");
                        *number += 1;
                        marker
                    }
                    _ => "• ".into(),
                };
                self.item_prefix = Some(format!("{indent}{marker}"));
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Tag::Link { dest_url, .. } => {
                self.link.push(dest_url.to_string());
                self.styles.push(Style::group("markdown.link"));
            }
            Tag::Image { dest_url, .. } => {
                self.push("[图片] ");
                self.link.push(dest_url.to_string());
            }
            Tag::Table(alignments) => {
                self.gap();
                self.flush_block();
                self.table = Some(TableBuilder {
                    alignments,
                    ..Default::default()
                });
            }
            Tag::TableHead => self
                .styles
                .push(Style::default().add_modifier(Modifier::BOLD)),
            Tag::TableCell => self.touch_source(),
            Tag::TableRow => {}
            _ => {}
        }
    }
    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                if self.lists.is_empty() {
                    self.gap();
                } else {
                    self.flush();
                }
            }
            TagEnd::Heading(_) => {
                self.flush();
                self.styles.pop();
                self.gap();
            }
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.gap();
                }
            }
            TagEnd::Item => self.flush(),
            TagEnd::Link => {
                self.styles.pop();
                if let Some(url) = self.link.pop() {
                    self.push(&format!(" ({url})"));
                }
            }
            TagEnd::Image => {
                if let Some(url) = self.link.pop() {
                    self.push(&format!(" ({url})"));
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push(std::mem::take(&mut table.cells));
                }
            }
            TagEnd::TableHead => {
                self.styles.pop();
                if let Some(table) = &mut self.table {
                    table.headings = std::mem::take(&mut table.cells);
                }
            }
            TagEnd::TableCell => {
                let style = self.style();
                let raw_source = self.line_range.take().map(|range| {
                    crate::scene::text::RawSource {
                        text: self.raw.clone(),
                        range,
                    }
                });
                if let Some(table) = &mut self.table {
                    let alignment =
                        match table.alignments.get(table.cells.len()) {
                            Some(pulldown_cmark::Alignment::Center) => {
                                ratatui::layout::Alignment::Center
                            }
                            Some(pulldown_cmark::Alignment::Right) => {
                                ratatui::layout::Alignment::Right
                            }
                            _ => ratatui::layout::Alignment::Left,
                        };
                    let mut cell = Line::from(std::mem::take(&mut self.spans))
                        .style(style)
                        .alignment(alignment);
                    cell.raw_source = raw_source;
                    table.cells.push(cell);
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    if table.rows.len() > 4096 {
                        self.blocks.push(NativeBlock {
                            lines: table
                                .headings
                                .into_iter()
                                .chain(table.rows.into_iter().flatten())
                                .collect::<Vec<_>>()
                                .into(),
                            ..Default::default()
                        });
                    } else {
                        self.blocks.push(NativeBlock {
                            table: Some(std::sync::Arc::new(NativeTable {
                                headings: table.headings,
                                rows: table.rows,
                            })),
                            ..Default::default()
                        });
                    }
                }
                self.gap();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;

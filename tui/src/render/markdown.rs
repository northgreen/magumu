//! Markdown只在内容准备阶段解析，不在render或滚动时调用；原文由业务历史完整保留
mod cache;
mod highlight;
pub(crate) fn code(source: &str, language: &str) -> Vec<Line<'static>> {
    highlight::code(source, language)
}
use super::{ACCENT, INK, MUTED, safe};
use crate::components::document::{NativeBlock, NativeTable};
pub(crate) use cache::prepare;
pub(crate) use cache::ready;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

#[derive(Default)]
struct Formatter {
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
    let mut formatter = Formatter::default();
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH;
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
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
            let last = source[range].lines().last().unwrap_or("").trim();
            formatter.live = live && !(last.starts_with("```") || last.starts_with("~~~"));
        }
        formatter.event(event);
    }
    formatter.flush();
    formatter.flush_block();
    formatter.blocks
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
            .fold(Style::default().fg(INK), |style, next| style.patch(*next))
    }
    fn push(&mut self, text: &str) {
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
                Style::default().fg(MUTED),
            ));
        }
        if let Some(prefix) = self.item_prefix.take() {
            spans.push(Span::styled(prefix, Style::default().fg(ACCENT)));
        } else if !self.lists.is_empty() {
            spans.push(Span::raw("  ".repeat(self.lists.len())));
        }
        spans.append(&mut self.spans);
        self.lines.push(Line::from(spans));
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
                self.lines.push(Line::styled(
                    format!(
                        "┌ {}",
                        if language.is_empty() {
                            "code"
                        } else {
                            &language
                        }
                    ),
                    Style::default().fg(MUTED),
                ));
                self.lines.extend(if self.live {
                    highlight::stream(&source, &language)
                } else {
                    highlight::code(&source, &language)
                });
                self.lines
                    .push(Line::styled("└", Style::default().fg(MUTED)));
                self.gap();
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => self.push(&text),
            Event::Code(text) => {
                self.spans.push(Span::styled(
                    safe(&text),
                    Style::default()
                        .fg(Color::Rgb(227, 195, 128))
                        .bg(Color::Rgb(30, 40, 42)),
                ));
            }
            // 终端保留源换行，既便于阅读流式日志，也避免长段落被拼成单条巨型逻辑行
            Event::SoftBreak | Event::HardBreak => self.flush(),
            Event::Rule => {
                self.gap();
                self.lines
                    .push(Line::styled("────────────────", Style::default().fg(MUTED)));
                self.gap();
            }
            Event::TaskListMarker(done) => self.push(if done { "[✓] " } else { "[ ] " }),
            Event::FootnoteReference(label) => self.push(&format!("[{label}]")),
            _ => {}
        }
    }
    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { .. } => {
                self.gap();
                self.styles
                    .push(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));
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
                self.styles.push(
                    Style::default()
                        .fg(ACCENT)
                        .add_modifier(Modifier::UNDERLINED),
                );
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
            Tag::TableRow | Tag::TableCell => {}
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
                if let Some(table) = &mut self.table {
                    let alignment = match table.alignments.get(table.cells.len()) {
                        Some(pulldown_cmark::Alignment::Center) => {
                            ratatui::layout::Alignment::Center
                        }
                        Some(pulldown_cmark::Alignment::Right) => ratatui::layout::Alignment::Right,
                        _ => ratatui::layout::Alignment::Left,
                    };
                    table.cells.push(
                        Line::from(std::mem::take(&mut self.spans))
                            .style(style)
                            .alignment(alignment),
                    );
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

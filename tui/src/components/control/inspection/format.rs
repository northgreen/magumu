//! 面向人的上下文分页；仅保留选中页，不能为翻页重复复制整份大历史。
use crate::scene::text::{Line, Span, Style};
use magumu_orchestration::{ContextInspection, Error, Result};
use std::fmt::{self, Write};
const PAGE_BYTES: usize = 65_536;
const PAGE_BREAKS: usize = 4096;

struct PageWriter {
    wanted: usize,
    current: usize,
    used: usize,
    breaks: usize,
    total: usize,
    #[cfg(test)]
    text: String,
    group: &'static str,
    fragments: Vec<(&'static str, String)>,
}
impl PageWriter {
    fn new(wanted: usize) -> Self {
        Self {
            wanted,
            current: 1,
            used: 0,
            breaks: 0,
            total: 0,
            #[cfg(test)]
            text: String::new(),
            group: "ui.text",
            fragments: Vec::new(),
        }
    }
    fn print(&mut self, args: fmt::Arguments<'_>) -> Result<()> {
        self.write_fmt(args)
            .map_err(|_| Error::Protocol("检视内容排版失败".into()))
    }
    fn write_segment(&mut self, mut text: &str) -> fmt::Result {
        while !text.is_empty() {
            if self.used == PAGE_BYTES || self.breaks == PAGE_BREAKS {
                self.current += 1;
                self.used = 0;
                self.breaks = 0;
            }
            let mut end = text.len().min(PAGE_BYTES - self.used);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            if end == 0 {
                self.current += 1;
                self.used = 0;
                self.breaks = 0;
                continue;
            }
            // 空行也有布局成本，不能用几万个换行绕过有界窗口准备。
            if let Some((index, _)) = text[..end]
                .match_indices('\n')
                .nth(PAGE_BREAKS - self.breaks - 1)
            {
                end = index + 1;
            }
            if self.current == self.wanted {
                #[cfg(test)]
                self.text.push_str(&text[..end]);
                if let Some((group, fragment)) = self.fragments.last_mut()
                    && *group == self.group
                {
                    fragment.push_str(&text[..end]);
                } else {
                    self.fragments.push((self.group, text[..end].to_owned()));
                }
            }
            self.total = self.total.saturating_add(end);
            self.used += end;
            self.breaks +=
                text[..end].bytes().filter(|byte| *byte == b'\n').count();
            text = &text[end..];
        }
        Ok(())
    }
}
impl Write for PageWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut start = 0;
        for (index, character) in text.char_indices() {
            if character.is_control() && !matches!(character, '\n' | '\t') {
                self.write_segment(&text[start..index])?;
                // 展示原始控制符的码点，既不执行ANSI，也不静默丢掉原文信息。
                write!(self, "\\u{{{:04x}}}", character as u32)?;
                start = index + character.len_utf8();
            }
        }
        self.write_segment(&text[start..])
    }
}

pub(super) fn localized_page(
    report: &ContextInspection,
    wanted: usize,
    view: &crate::localization::View,
) -> Result<Vec<Line<'static>>> {
    let mut writer = PageWriter::new(wanted);
    let task = report.task.map_or_else(
        || view.label("inspect-undetermined"),
        |id| id.to_string(),
    );
    let run = report.run.map_or_else(
        || view.label("inspect-undetermined"),
        |id| id.to_string(),
    );
    let tokens = report.tokens.map_or_else(
        || view.label("inspect-unavailable"),
        |count| count.to_string(),
    );
    writer.group = "ui.title";
    writer.print(format_args!(
        "{}\n",
        view.fields(
            "inspect-overview",
            [
                ("agent", report.agent.to_string()),
                ("session", report.session.to_string()),
                ("model", report.model.clone()),
                ("revision", report.revision.to_string()),
                ("task", task),
                ("run", run),
            ]
        )
    ))?;
    writer.group = "ui.muted";
    writer.print(format_args!(
        "{}\n",
        view.fields(
            "inspect-budget",
            [
                ("tokens", tokens),
                ("budget", report.input_budget.to_string()),
                ("pending", report.would_apply.to_string()),
            ]
        )
    ))?;
    if let Some(usage) = &report.context_usage {
        let status = crate::ContextStatus::from_usage(
            report.agent,
            report.revision,
            crate::ContextOrigin::Candidate,
            usage,
        );
        writer.print(format_args!(
            "{}\n",
            view.fields(
                "inspect-capacity",
                [
                    ("source", status.source.label(view)),
                    ("capacity", status.capacity.to_string()),
                    ("reserve", status.output_reserve.to_string()),
                    ("budget", status.input_budget.to_string()),
                ]
            )
        ))?;
        writer.group = "ui.title";
        writer.print(format_args!(
            "{}\n",
            view.fields(
                "inspect-occupancy",
                [
                    (
                        "capacity",
                        format!(
                            "{:.1}",
                            status.used as f64 * 100.0
                                / status.capacity.max(1) as f64
                        )
                    ),
                    (
                        "budget",
                        format!(
                            "{:.1}",
                            status.used as f64 * 100.0
                                / status.input_budget.max(1) as f64
                        )
                    ),
                ]
            )
        ))?;
        for (part, cells) in status.parts.iter().zip(status.bar_cells(48)) {
            writer.group = part.group();
            writer.print(format_args!("{}", "█".repeat(cells)))?;
        }
        writer.group = "ui.muted";
        writer
            .print(format_args!("\n{}\n", view.label("inspect-composition")))?;
        for part in &status.parts {
            writer.group = part.group();
            writer.print(format_args!(
                "{:<9} {:>9} tokens  ({:>5.1}%)\n",
                format!("{}:", part.name),
                part.tokens,
                status.part_percent(part.tokens),
            ))?;
        }
        writer.group = "ui.muted";
    }
    if let Some(materialization) = &report.materialization {
        writer.print(format_args!(
            "{}\n",
            view.fields(
                "inspect-materialization",
                [
                    ("epoch", materialization.epoch.to_string()),
                    ("reason", materialization.reason.key().into()),
                ]
            )
        ))?;
    }
    for warning in &report.warnings {
        writer.group = "diagnostic.warning";
        writer.print(format_args!(
            "{}\n",
            view.fields("inspect-warning", [("diagnostic", warning.clone()),])
        ))?;
    }
    if report.would_compress {
        writer.group = "diagnostic.warning";
        writer
            .print(format_args!("{}\n", view.label("inspect-compression")))?;
    }
    if let Some(error) = &report.problem {
        writer.group = "diagnostic.error";
        writer.print(format_args!(
            "{}\n",
            view.fields("inspect-error", [("diagnostic", error.to_string()),])
        ))?;
    }
    if let Some(request) = &report.request {
        writer.group = "ui.muted";
        writer.print(format_args!(
            "{}\n",
            view.fields(
                "inspect-request",
                [
                    (
                        "limit",
                        request.output_limit.map_or_else(
                            || view.label("inspect-provider-limit"),
                            |limit| limit.to_string()
                        )
                    ),
                    (
                        "cache",
                        view.label(if request.cache_key.is_some() {
                            "inspect-cache-known"
                        } else {
                            "inspect-cache-unknown"
                        })
                    ),
                    ("count", request.messages.len().to_string()),
                ]
            )
        ))?;
        for (index, message) in request.messages.iter().enumerate() {
            let section = match index {
                1 if report.materialization.is_some()
                    && message.content.starts_with("<session-history>") =>
                {
                    " · M0"
                }
                2 if report.materialization.is_some()
                    && message
                        .content
                        .starts_with("<session-history-since>") =>
                {
                    " · M1"
                }
                _ => "",
            };
            writer.group = "ui.title";
            writer.print(format_args!(
                "\n▎ [{index}] {}{section}\n",
                message.role
            ))?;
            writer.group = match message.role.as_str() {
                "system" => "ui.text",
                "user" => "user.surface",
                "tool" => "tool.surface",
                _ => "ui.text",
            };
            writer
                .write_str(&message.content)
                .map_err(|_| Error::Protocol("检视正文失败".into()))?;
            writer.print(format_args!("\n"))?;
            for block in &message.blocks {
                match block {
                    magumu_orchestration::ContentBlock::Text { text } => {
                        writer.print(format_args!("附加文字：{text}\n"))?;
                    }
                    magumu_orchestration::ContentBlock::Image { image } => {
                        writer.print(format_args!(
                            "图片 {} {}×{} · {}字节 · 来源 {} · 摘要 {}\n",
                            image.mime,
                            image.width,
                            image.height,
                            image.bytes,
                            image.source,
                            image.digest,
                        ))?;
                    }
                }
            }
            if let Some(call) = &message.call_id {
                writer.group = "ui.muted";
                writer.print(format_args!("tool_call_id: {call}\n"))?;
            }
            for call in &message.calls {
                writer.group = "markdown.code";
                writer.print(format_args!(
                    "调用 {} · {}\n{}\n",
                    call.id,
                    call.name,
                    serde_json::to_string_pretty(&call.arguments)?
                ))?;
            }
        }
        writer.group = "ui.title";
        writer.print(format_args!(
            "\n{}\n",
            view.fields(
                "inspect-tools",
                [("count", request.tools.len().to_string()),]
            )
        ))?;
        for tool in request.tools.iter() {
            writer.group = "ui.title";
            writer.print(format_args!("\n{}\n", tool.name))?;
            writer.group = "ui.text";
            writer.print(format_args!("{}\n", tool.description))?;
            writer.group = "markdown.code";
            writer.print(format_args!(
                "input schema:\n{}\n",
                serde_json::to_string_pretty(&tool.input)?
            ))?;
        }
    } else {
        writer.group = "diagnostic.warning";
        writer
            .print(format_args!("{}\n", view.label("inspect-no-candidate")))?;
    }
    if let Some(inventory) = &report.instructions {
        writer.group = "ui.muted";
        writer.print(format_args!(
            "\n{}\n{}\n",
            view.label("inspect-instructions"),
            serde_json::to_string_pretty(inventory)?
        ))?;
    }
    if wanted > writer.current {
        return Err(Error::InvalidArguments(format!(
            "检视只有{}页",
            writer.current
        )));
    }
    let header = format!(
        "{}\n\n",
        view.fields(
            "inspect-header",
            [
                ("page", wanted.to_string()),
                ("pages", writer.current.to_string()),
                ("bytes", writer.total.to_string()),
            ]
        )
    );
    let mut fragments = vec![("ui.muted", header)];
    fragments.extend(writer.fragments);
    Ok(styled_lines(fragments))
}

/// 样式来自结构化字段，不解析正文里的Markdown、ANSI或伪造标题。
/// 分页边界可能落在消息中间，仍保留该段的角色样式和全部字符。
fn styled_lines(fragments: Vec<(&'static str, String)>) -> Vec<Line<'static>> {
    let mut lines = vec![Line::default()];
    for (group, text) in fragments {
        for (index, part) in text.split('\n').enumerate() {
            if index != 0 {
                lines.push(Line::default());
            }
            if !part.is_empty() {
                let line = lines.last_mut().unwrap();
                if matches!(group, "user.surface" | "tool.surface") {
                    line.style = Style::group(group);
                }
                line.spans
                    .push(Span::styled(part.to_owned(), Style::group(group)));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rich_lines_preserve_literal_content_and_role_styles_across_fragments() {
        let lines = styled_lines(vec![
            ("ui.title", "消息\n".into()),
            ("user.surface", "**原文**\n中文🙂".into()),
            ("ui.muted", "尾部".into()),
        ]);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].spans[0].content, "**原文**");
        assert_eq!(lines[1].spans[0].style.groups.as_ref(), &["user.surface"]);
        assert_eq!(lines[2].spans[0].content, "中文🙂");
        assert_eq!(lines[2].spans[1].content, "尾部");
        assert_ne!(lines[2].spans[0].style, lines[2].spans[1].style);
        let theme = crate::components::theme_provider::default_theme()
            .compile(0)
            .unwrap();
        assert_ne!(
            lines[0].spans[0].style.resolve(&theme),
            lines[2].spans[1].style.resolve(&theme)
        );
        assert!(
            lines[1].style.resolve(&theme).bg.is_some(),
            "用户消息背景必须覆盖整行而非只覆盖字形"
        );
    }
    #[test]
    fn large_unicode_pages_are_bounded_and_reconstruct_without_data_loss() {
        let original = "中文🙂 abc\n".repeat(30_000);
        let mut first = PageWriter::new(1);
        first.write_str(&original).unwrap();
        assert!(first.current > 1);
        assert!(first.text.len() <= PAGE_BYTES);
        let mut restored = String::new();
        for page in 1..=first.current {
            let mut output = PageWriter::new(page);
            output.write_str(&original).unwrap();
            assert!(output.text.len() <= PAGE_BYTES);
            restored.push_str(&output.text);
        }
        assert_eq!(restored, original);
    }
    #[test]
    fn exact_page_boundary_does_not_create_a_phantom_page() {
        let mut output = PageWriter::new(1);
        output.write_str(&"x".repeat(PAGE_BYTES)).unwrap();
        output.write_str("").unwrap();
        assert_eq!(output.current, 1);
        output.write_str("中").unwrap();
        assert_eq!(output.current, 2);
    }
    #[test]
    fn terminal_controls_are_displayed_as_codepoints_not_executed_or_dropped() {
        let mut output = PageWriter::new(1);
        output
            .write_str("\u{1b}]52;c;clipboard\u{7}\n\t尾部")
            .unwrap();
        assert_eq!(output.text, "\\u{001b}]52;c;clipboard\\u{0007}\n\t尾部");
        assert!(!output.text.contains('\u{1b}'));
    }
    #[test]
    fn many_empty_lines_are_paged_without_exhausting_window_layout_limits() {
        let text = "\n".repeat(PAGE_BREAKS * 2 + 1);
        let mut combined = String::new();
        for page in 1..=3 {
            let mut output = PageWriter::new(page);
            output.write_str(&text).unwrap();
            assert_eq!(output.current, 3);
            assert!(output.text.len() <= PAGE_BREAKS);
            combined.push_str(&output.text);
        }
        assert_eq!(combined, text);
    }
}

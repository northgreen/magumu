//! 缓存逻辑行到屏幕行的索引；滚动只交给Paragraph可见附近的行，不从历史开头重新排版
use ratatui::{
    text::Line,
    widgets::{Paragraph, Wrap},
};
#[derive(Default, Clone)]
pub(crate) struct WrappedLines {
    revision: Option<u64>,
    lines: std::sync::Arc<Vec<Line<'static>>>,
    offsets: std::sync::Arc<Vec<usize>>,
}
impl WrappedLines {
    pub fn screen_line(&self, logical: usize) -> usize {
        self.offsets.get(logical).copied().unwrap_or(0)
    }
    pub fn row_height(&self, logical: usize) -> usize {
        self.offsets
            .get(logical + 1)
            .copied()
            .unwrap_or(0)
            .saturating_sub(self.screen_line(logical))
            .max(1)
    }
    pub fn logical_line(&self, screen: usize) -> usize {
        self.offsets
            .partition_point(|offset| *offset <= screen)
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }
    pub(crate) fn current(&self, revision: u64) -> bool {
        self.revision == Some(revision)
    }
    pub fn update(&mut self, revision: u64, width: u16, lines: &[Line<'static>]) {
        if self.revision == Some(revision) {
            return;
        }
        let common = self
            .lines
            .iter()
            .zip(lines)
            .take_while(|(old, new)| old == new)
            .count();
        let cached = std::sync::Arc::make_mut(&mut self.lines);
        let offsets = std::sync::Arc::make_mut(&mut self.offsets);
        cached.truncate(common);
        offsets.truncate(common + 1);
        if offsets.is_empty() {
            offsets.push(0);
        }
        for line in &lines[common..] {
            let count = Paragraph::new(line.clone())
                .wrap(Wrap { trim: false })
                .line_count(width);
            offsets.push(offsets.last().unwrap().saturating_add(count));
            cached.push(line.clone());
        }
        self.revision = Some(revision);
    }
    pub fn count(&self) -> usize {
        self.offsets.last().copied().unwrap_or(0)
    }
    pub(crate) fn screen_lines(&self, scroll: usize, height: usize) -> (Vec<Line<'static>>, u16) {
        let (range, local) = self.visible(scroll, height);
        (self.lines[range].to_vec(), local)
    }
    pub fn visible(&self, scroll: usize, height: usize) -> (std::ops::Range<usize>, u16) {
        let start = self
            .offsets
            .partition_point(|offset| *offset <= scroll)
            .saturating_sub(1)
            .min(self.lines.len());
        let end = self
            .offsets
            .partition_point(|offset| *offset < scroll.saturating_add(height))
            .min(self.lines.len())
            .max(start);
        (
            start..end,
            scroll
                .saturating_sub(self.offsets.get(start).copied().unwrap_or(0))
                .min(u16::MAX as usize) as u16,
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{
        buffer::Buffer,
        layout::Rect,
        style::{Color, Style},
        text::Span,
        widgets::Widget,
    };
    #[test]
    fn indexed_view_matches_full_paragraph_for_unicode_styles_whitespace_and_all_scroll_positions()
    {
        let lines = vec![
            Line::from("hello world 中文 emoji 👩‍💻"),
            Line::from("     indent and spaces  "),
            Line::from(""),
            Line::from(vec![
                Span::styled("coloured 中文", Style::default().fg(Color::Red)),
                Span::raw(" trailing words"),
            ]),
            Line::from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            Line::from("last"),
        ];
        for width in [1, 2, 7, 12, 25] {
            let mut layout = WrappedLines::default();
            layout.update(1, width, &lines);
            assert_eq!(
                layout.count(),
                Paragraph::new(lines.clone())
                    .wrap(Wrap { trim: false })
                    .line_count(width)
            );
            for scroll in 0..layout.count() {
                let area = Rect::new(0, 0, width, 4);
                let mut expected = Buffer::empty(area);
                Paragraph::new(lines.clone())
                    .wrap(Wrap { trim: false })
                    .scroll((scroll as u16, 0))
                    .render(area, &mut expected);
                let (range, local) = layout.visible(scroll, 4);
                let mut actual = Buffer::empty(area);
                Paragraph::new(lines[range].to_vec())
                    .wrap(Wrap { trim: false })
                    .scroll((local, 0))
                    .render(area, &mut actual);
                assert_eq!(actual, expected, "width={width}, scroll={scroll}");
            }
        }
    }
    #[test]
    fn append_replace_and_shrink_invalidate_only_changed_suffix() {
        let mut layout = WrappedLines::default();
        let mut lines = vec![Line::from("fixed history"), Line::from("tail")];
        layout.update(1, 10, &lines);
        lines[1] = Line::from("tail streaming longer and longer");
        layout.update(2, 10, &lines);
        assert_eq!(
            layout.count(),
            Paragraph::new(lines.clone())
                .wrap(Wrap { trim: false })
                .line_count(10)
        );
        lines.truncate(1);
        layout.update(3, 10, &lines);
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(layout.count(), 2);
    }
}

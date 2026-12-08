//! 保留式文本的词边界折行；按完整字素的显示列宽约束每一行
use super::{flow::TextRow, tree::Run};
use std::collections::VecDeque;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[cfg(test)]
#[path = "word_wrap_tests.rs"]
mod regression_tests;

#[derive(Clone)]
struct Glyph<'a> {
    text: &'a str,
    run: &'a Run,
    bytes: std::ops::Range<usize>,
}
impl Glyph<'_> {
    fn width(&self) -> usize {
        self.text.width()
    }
    fn whitespace(&self) -> bool {
        self.text != "\u{a0}" && self.text.chars().all(char::is_whitespace)
    }
}
#[derive(Default)]
struct Wrapper<'a> {
    rows: Vec<Vec<Glyph<'a>>>,
    line: Vec<Glyph<'a>>,
    word: Vec<Glyph<'a>>,
    spaces: VecDeque<Glyph<'a>>,
    line_width: usize,
    word_width: usize,
    space_width: usize,
    previous_word: bool,
}
impl<'a> Wrapper<'a> {
    fn finish_segment(&mut self) {
        self.line.extend(self.spaces.drain(..));
        self.line.append(&mut self.word);
        self.line_width += self.space_width + self.word_width;
        self.space_width = 0;
        self.word_width = 0;
    }
    fn finish_row(&mut self, width: usize) {
        self.rows.push(std::mem::take(&mut self.line));
        let mut remaining = width.saturating_sub(self.line_width);
        self.line_width = 0;
        while self
            .spaces
            .front()
            .is_some_and(|glyph| glyph.width() <= remaining)
        {
            let glyph = self.spaces.pop_front().expect("已检查空格队列");
            self.space_width -= glyph.width();
            remaining -= glyph.width();
        }
    }
    fn push(&mut self, mut glyph: Glyph<'a>, width: usize) {
        // 与测量和硬折行共用四列tab stop；原始Run保持完整。
        if glyph.text == "\t" {
            for _ in 0..4 - self.column() % 4 {
                self.push_glyph(
                    Glyph {
                        text: " ",
                        run: glyph.run,
                        bytes: glyph.bytes.clone(),
                    },
                    width,
                );
            }
            return;
        }
        // 一列视口无法容纳双宽字，显示占位符但保留树中的原始字素。
        if glyph.width() > width {
            glyph.text = "�";
        }
        self.push_glyph(glyph, width);
    }
    /// 已提交片段及待提交词/空白共用同一显示列坐标。
    fn column(&self) -> usize {
        self.line_width + self.space_width + self.word_width
    }
    fn push_glyph(&mut self, glyph: Glyph<'a>, width: usize) {
        let size = glyph.width();
        let whitespace = glyph.whitespace();
        if (self.previous_word && whitespace)
            || (self.line.is_empty() && self.column() + size > width)
        {
            self.finish_segment();
        }
        if self.line_width >= width
            || (size > 0 && self.column() + size > width)
        {
            self.finish_row(width);
            if whitespace && self.spaces.is_empty() {
                return;
            }
        }
        if whitespace {
            self.space_width += size;
            self.spaces.push_back(glyph);
        } else {
            self.word_width += size;
            self.word.push(glyph);
        }
        self.previous_word = !whitespace;
    }
    fn finish(mut self) -> Vec<TextRow> {
        self.finish_segment();
        if !self.line.is_empty() || self.rows.is_empty() {
            self.rows.push(self.line);
        }
        self.rows
            .into_iter()
            .map(|glyphs| {
                let mut row = TextRow::default();
                for glyph in glyphs {
                    row.push(
                        glyph.text,
                        glyph.run.highlight.as_deref(),
                        &glyph.run.groups,
                    );
                    row.source(glyph.bytes.clone(), glyph.width() as u16);
                }
                row
            })
            .collect()
    }
}
pub(super) fn rows(runs: &[Run], width: u16) -> Vec<TextRow> {
    if width == 0 {
        return vec![];
    }
    fitting_rows(runs, width).unwrap_or_else(|| wrapped_rows(runs, width))
}

/// 单一样式、显示宽度已在列宽内的完整源行无需逐字素入队再重组。
/// 多Run同一行、控制符及可能折行的输入仍交给原词边界算法。
fn fitting_rows(runs: &[Run], width: u16) -> Option<Vec<TextRow>> {
    let mut rows = Vec::new();
    let mut row = TextRow::default();
    let mut occupied = false;
    let mut offset = 0;
    for run in runs {
        for segment in run.text.split_inclusive('\n') {
            let text = segment.strip_suffix('\n').unwrap_or(segment);
            let columns = text.width();
            if columns > usize::from(width)
                || text.chars().any(char::is_control)
                || (!text.is_empty() && occupied)
            {
                return None;
            }
            if !text.is_empty() {
                row.fragments.push(super::flow::Fragment {
                    text: text.into(),
                    highlight: run.highlight.clone(),
                    groups: run.groups.clone(),
                });
                row.width = columns as u16;
                let mut column = 0;
                for (byte, glyph) in text.grapheme_indices(true) {
                    row.sources.push(super::flow::SourceCell {
                        column,
                        width: glyph.width() as u16,
                        bytes: offset + byte..offset + byte + glyph.len(),
                    });
                    column += glyph.width() as u16;
                }
                occupied = true;
            }
            offset += segment.len();
            if segment.ends_with('\n') {
                rows.push(row);
                row = TextRow {
                    source_line: rows.len(),
                    ..Default::default()
                };
                occupied = false;
            }
        }
    }
    rows.push(row);
    Some(rows)
}

fn wrapped_rows(runs: &[Run], width: u16) -> Vec<TextRow> {
    let text = runs.iter().map(|run| run.text.as_str()).collect::<String>();
    let mut index = 0;
    let mut end = runs.first().map_or(0, |run| run.text.len());
    let mut wrapper = Wrapper::default();
    let mut rows = Vec::new();
    let mut source_line = 0;
    for (offset, text) in text.grapheme_indices(true) {
        while offset >= end && index + 1 < runs.len() {
            index += 1;
            end += runs[index].text.len();
        }
        if text == "\n" {
            rows.extend(wrapper.finish().into_iter().map(|mut row| {
                row.source_line = source_line;
                row
            }));
            wrapper = Wrapper::default();
            source_line += 1;
        } else if let Some(run) = runs.get(index) {
            wrapper.push(
                Glyph {
                    text,
                    run,
                    bytes: offset..offset + text.len(),
                },
                width as usize,
            );
        }
    }
    rows.extend(wrapper.finish().into_iter().map(|mut row| {
        row.source_line = source_line;
        row
    }));
    rows
}

#[cfg(test)]
mod fitting_tests {
    use super::*;
    use proptest::prelude::*;
    #[test]
    fn chinese_source_fits_its_natural_display_width() {
        let text = "let HISTORY_48800 = \"中文历史\";";
        let runs = vec![Run {
            text: text.into(),
            highlight: None,
            groups: vec![],
        }];
        let width = text.width() as u16;
        assert!(text.len() > usize::from(width));
        assert!(fitting_rows(&runs, width).is_some());
        assert_eq!(rows(&runs, width), wrapped_rows(&runs, width));
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]
        #[test]
        fn natural_width_matches_grapheme_reference_without_tabs(
            chars in prop::collection::vec(any::<char>(), 0..200),
        ) {
            let text = chars.into_iter().filter(|c| *c != '\t').collect::<String>();
            let expected = text.split('\n').map(|line| {
                line.graphemes(true).map(|g| g.width() as u32).sum::<u32>()
            }).max().unwrap_or(0);
            let node = super::super::Node {
                id: 1, highlight: None, click: None,
                geometry: Default::default(),
                content: super::super::Content::Text {
                    runs: vec![Run { text, highlight: None, groups: vec![] }],
                    overflow: super::super::Overflow::WordWrap,
                },
            };
            prop_assert_eq!(super::super::flow::natural_width(&node), expected);
        }
        #[test]
        fn fitting_path_matches_grapheme_reference(
            texts in prop::collection::vec("[a-z 中文é\u{301}\u{a0}]{0,30}", 0..30),
            width in 1u16..160,
        ) {
            let runs = texts.iter().enumerate().flat_map(|(index, text)| {
                let newline = Run { text: if index == 0 { "" } else { "\n" }.into(),
                    highlight: None, groups: vec![] };
                [newline, Run { text: text.clone(), highlight: Some("ui.text".into()),
                    groups: vec!["text.bold".into()] }]
            }).collect::<Vec<_>>();
            prop_assert_eq!(rows(&runs, width), wrapped_rows(&runs, width));
        }
    }
    #[test]
    fn cross_run_grapheme_and_control_characters_keep_reference_path() {
        let runs = vec![
            Run {
                text: "a".into(),
                highlight: None,
                groups: vec![],
            },
            Run {
                text: "\u{301}\t\r\n界".into(),
                highlight: Some("ui.text".into()),
                groups: vec![],
            },
        ];
        assert!(fitting_rows(&runs, 100).is_none());
        assert_eq!(rows(&runs, 100), wrapped_rows(&runs, 100));
    }
}

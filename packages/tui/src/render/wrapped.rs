//! Document上层适配的保留式节点与行索引；滚动只裁切既有Layout，主题只参与paint
use crate::scene::{
    self, Batch, Content, Edit, Geometry, Node, Overflow, Run, Tree, text::Line,
};
use ratatui::{buffer::Buffer, layout::Rect};
mod selection;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
#[derive(Default, Clone)]
/// 由调用方按Buffer/宽度/页选择隔离的派生布局；同宽稳定前缀共享节点与行索引
pub(crate) struct WrappedLines {
    pub(crate) task_selection: Option<std::ops::Range<usize>>,
    pub(crate) task_nodes:
        std::sync::Arc<Vec<(std::ops::Range<usize>, magumu_session_api::Id)>>,
    revision: Option<u64>,
    lines: std::sync::Arc<Vec<Arc<Line<'static>>>>,
    offsets: std::sync::Arc<Vec<usize>>,
    charges: std::sync::Arc<Vec<usize>>,
    tree: Arc<Tree>,
    ids: Vec<u64>,
    chunks: Vec<std::ops::Range<usize>>,
    next_id: u64,
    source_rows: Arc<BTreeMap<usize, usize>>,
    source_hashes: Arc<Vec<u64>>,
    engine: Arc<scene::layout::Engine>,
    layout: Option<Arc<scene::layout::Layout>>,
}
struct NodeBatch {
    ids: Vec<u64>,
    chunks: Vec<std::ops::Range<usize>>,
    next_id: u64,
    common_chunks: usize,
    common_lines: usize,
    edits: Vec<Edit>,
}
impl WrappedLines {
    /// 对隐藏布局按展开正文保守收费；前缀成本随不可变布局复用。
    pub(crate) fn cache_charge(&self) -> usize {
        self.charges.last().copied().unwrap_or(0)
            + self.task_nodes.capacity()
                * std::mem::size_of::<(
                    std::ops::Range<usize>,
                    magumu_session_api::Id,
                )>()
    }
    pub(crate) fn snapshot(
        &self,
        width: u16,
    ) -> crate::components::DocumentLayoutSnapshot {
        crate::components::DocumentLayoutSnapshot {
            tree_revision: self.tree.revision(),
            nodes: self.tree.len(),
            text_pages: self.ids.len(),
            rows: self.count(),
            width,
        }
    }
    /// 零起点源行到屏幕行前缀偏移；越界返回零，不触发重新排版
    pub fn screen_line(&self, logical: usize) -> usize {
        self.offsets.get(logical).copied().unwrap_or(0)
    }
    /// 指定源行占用的屏幕行数，至少为1，用于夹紧块内阅读锚点
    pub fn row_height(&self, logical: usize) -> usize {
        self.offsets
            .get(logical + 1)
            .copied()
            .unwrap_or(0)
            .saturating_sub(self.screen_line(logical))
            .max(1)
    }
    /// 从屏幕行二分回溯源行索引，夹紧到已有源行范围
    pub fn logical_line(&self, screen: usize) -> usize {
        self.offsets
            .partition_point(|offset| *offset <= screen)
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }
    pub(crate) fn current(&self, revision: u64) -> bool {
        self.revision == Some(revision)
    }
    /// 在当前宽度分区内更新内容；树、几何和源行计数全部成功后才发布候选
    ///
    /// width变化须由上层选择另一个WrappedLines，不能只复用同revision的旧宽缓存
    #[cfg(test)]
    pub fn update(
        &mut self,
        revision: u64,
        width: u16,
        lines: &[Line<'static>],
    ) -> magumu_session_api::Result<()> {
        let lines = lines.iter().cloned().map(Arc::new).collect::<Vec<_>>();
        self.update_shared(revision, width, &lines)
    }
    /// 已受检的行共享原对象；后台候选只复制指针索引，保持旧成功画面可读。
    pub(crate) fn update_shared(
        &mut self,
        revision: u64,
        width: u16,
        lines: &[Arc<Line<'static>>],
    ) -> magumu_session_api::Result<()> {
        if self.revision == Some(revision) {
            return Ok(());
        }
        let common_lines = self
            .lines
            .iter()
            .zip(lines)
            .take_while(|(old, new)| Arc::ptr_eq(old, new) || old == new)
            .count();
        if common_lines == lines.len()
            && common_lines == self.lines.len()
            && self.layout.is_some()
        {
            self.revision = Some(revision);
            return Ok(());
        }
        let mut candidate = self.prepare_nodes(lines, common_lines)?;
        let tree = self.tree.as_ref().clone().apply_document(
            Batch {
                revision: self.tree.revision(),
                edits: std::mem::take(&mut candidate.edits),
            },
            &document_groups(lines),
        )?;
        let mut engine = self.engine.as_ref().clone();
        let layout = engine.document(
            &tree,
            width,
            self.layout.as_deref(),
            candidate.common_chunks,
        )?;
        let counts = source_row_counts(lines, &layout, &candidate)?;
        self.publish_source(lines, counts, &candidate);
        self.revision = Some(revision);
        self.tree = Arc::new(tree);
        self.engine = Arc::new(engine);
        self.ids = candidate.ids;
        self.chunks = candidate.chunks;
        self.next_id = candidate.next_id;
        self.layout = Some(Arc::new(layout));
        Ok(())
    }
    fn prepare_nodes(
        &self,
        lines: &[Arc<Line<'static>>],
        common_lines: usize,
    ) -> magumu_session_api::Result<NodeBatch> {
        let common_chunks = self
            .chunks
            .partition_point(|range| range.end <= common_lines);
        let common = common_chunks
            .checked_sub(1)
            .map_or(0, |index| self.chunks[index].end);
        let mut edits = Vec::new();
        for id in &self.ids[common_chunks..] {
            edits.push(Edit::Remove { id: *id });
        }
        let mut next_id = self.next_id.max(1);
        let mut ids = self.ids[..common_chunks].to_vec();
        let mut chunks = self.chunks[..common_chunks].to_vec();
        let mut start = common;
        while start < lines.len() {
            let end = chunk_end(lines, start);
            next_id = next_id.checked_add(1).ok_or_else(|| {
                magumu_session_api::Error::InvalidOutput(
                    "Document节点ID耗尽".into(),
                )
            })?;
            ids.push(next_id);
            edits.push(Edit::Put {
                node: text_node(next_id, &lines[start..end]),
            });
            chunks.push(start..end);
            start = end;
        }
        edits.push(Edit::Put {
            node: document_root(ids.clone()),
        });
        edits.push(Edit::Root { id: 1 });
        Ok(NodeBatch {
            ids,
            chunks,
            next_id,
            common_chunks,
            common_lines: common,
            edits,
        })
    }
    fn publish_source(
        &mut self,
        lines: &[Arc<Line<'static>>],
        counts: Vec<usize>,
        candidate: &NodeBatch,
    ) {
        let source_rows = Arc::make_mut(&mut self.source_rows);
        source_rows.retain(|_, logical| *logical < candidate.common_lines);
        for (logical, line) in
            lines.iter().enumerate().skip(candidate.common_lines)
        {
            if let Some(map) = &line.source_map
                && !map.ranges.is_empty()
            {
                source_rows.entry(map.line).or_insert(logical);
            }
        }
        let cached = std::sync::Arc::make_mut(&mut self.lines);
        let hashes = Arc::make_mut(&mut self.source_hashes);
        hashes.truncate(candidate.common_lines);
        let offsets = std::sync::Arc::make_mut(&mut self.offsets);
        let charges = std::sync::Arc::make_mut(&mut self.charges);
        cached.truncate(candidate.common_lines);
        offsets.truncate(candidate.common_lines + 1);
        charges.truncate(candidate.common_lines + 1);
        if offsets.is_empty() {
            offsets.push(0);
        }
        if charges.is_empty() {
            charges.push(0);
        }
        for (line, count) in lines[candidate.common_lines..].iter().zip(counts)
        {
            let previous = hashes.last().copied().unwrap_or(0);
            hashes.push(crate::scene::text::prefix_hash(previous, line));
            offsets.push(offsets.last().unwrap().saturating_add(count));
            cached.push(line.clone());
            // 覆盖源行、Tree文本及排版片段副本；同主题无需另一份几何。
            let cost =
                1024 + line.source_map.as_ref().map_or(0, |source| {
                    // 逐字素来源范围比原字符大；按实际容量收费，不能只计文本字节。
                    source.ranges.capacity().saturating_mul(
                        std::mem::size_of::<(
                            std::ops::Range<usize>,
                            std::ops::Range<usize>,
                        )>(),
                    )
                }) + line
                    .spans
                    .iter()
                    .map(|span| {
                        span.content.len().saturating_mul(8)
                            + span
                                .style
                                .groups
                                .iter()
                                .map(|g| g.len() * 8 + 128)
                                .sum::<usize>()
                    })
                    .sum::<usize>();
            charges.push(charges.last().unwrap().saturating_add(cost));
        }
    }
    /// 总屏幕行数，直接读取前缀索引，不从历史起点扫描
    pub fn count(&self) -> usize {
        self.offsets.last().copied().unwrap_or(0)
    }
    pub(crate) fn paint(
        &self,
        area: Rect,
        scroll: usize,
        horizontal: u16,
        theme: &scene::highlight::ResolvedTheme,
    ) -> Buffer {
        let mut cells = Buffer::empty(area);
        let Some(base) = &self.layout else {
            return cells;
        };
        let mut layout = scene::layout::Layout {
            scene: base.scene.clone(),
            revision: base.revision,
            area,
            placements: vec![scene::layout::Placement {
                node: 1,
                parent: None,
                clip: area,
                region: scene::layout::Region {
                    x: area.x.into(),
                    y: area.y.into(),
                    width: area.width.into(),
                    height: area.height.into(),
                },
            }],
            text: BTreeMap::new(),
            scroll_bounds: BTreeMap::new(),
        };
        let (range, _) = self.visible(scroll, area.height as usize);
        let start = self
            .chunks
            .partition_point(|chunk| chunk.end <= range.start);
        let end = self.chunks.partition_point(|chunk| chunk.start < range.end);
        for index in start..end {
            let id = self.ids[index];
            let mut placement = base.placements[index + 1].clone();
            placement.clip = area;
            placement.region.x += i64::from(area.x) - i64::from(horizontal);
            placement.region.y += i64::from(area.y) - scroll as i64;
            layout.placements.push(placement);
            layout.text.insert(id, base.text[&id].clone());
        }
        scene::paint::paint(&self.tree, &layout, theme, &mut cells)
            .expect("同一场景布局");
        // 行背景属于真实排版矩形，覆盖空白及宽字续列，不向原文补空格。
        for logical in range {
            let resolved = self.lines[logical].style.resolve(theme);
            let selected = self.lines[logical]
                .style
                .groups
                .iter()
                .any(|group| group == "ui.selected");
            if resolved.bg.is_none() && !selected {
                continue;
            }
            let first = self.screen_line(logical).saturating_sub(scroll);
            let last = self
                .screen_line(logical + 1)
                .saturating_sub(scroll)
                .min(area.height as usize);
            for row in first..last {
                for x in area.x..area.right() {
                    let cell = &mut cells[(x, area.y + row as u16)];
                    if let Some(background) = resolved.bg {
                        cell.set_bg(background);
                    }
                    if selected {
                        cell.set_style(
                            ratatui::style::Style::default()
                                .add_modifier(resolved.add_modifier),
                        );
                    }
                }
            }
        }
        cells
    }
    pub fn visible(
        &self,
        scroll: usize,
        height: usize,
    ) -> (std::ops::Range<usize>, u16) {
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
fn source_row_counts(
    lines: &[Arc<Line<'static>>],
    layout: &scene::layout::Layout,
    candidate: &NodeBatch,
) -> magumu_session_api::Result<Vec<usize>> {
    let mut counts = vec![0usize; lines.len() - candidate.common_lines];
    for (range, id) in candidate.chunks[candidate.common_chunks..]
        .iter()
        .zip(&candidate.ids[candidate.common_chunks..])
    {
        let mut source_lines = 0;
        let boundaries = lines[range.clone()]
            .iter()
            .map(|line| {
                source_lines += 1 + line
                    .spans
                    .iter()
                    .map(|span| {
                        span.content
                            .bytes()
                            .filter(|byte| *byte == b'\n')
                            .count()
                    })
                    .sum::<usize>();
                source_lines
            })
            .collect::<Vec<_>>();
        for row in layout.text[id].iter() {
            let local =
                boundaries.partition_point(|end| *end <= row.source_line);
            if local >= range.len() {
                return Err(magumu_session_api::Error::InvalidOutput(
                    "Document物理行来源索引越界".into(),
                ));
            }
            counts[range.start - candidate.common_lines + local] += 1;
        }
    }
    Ok(counts)
}
fn document_groups(lines: &[Arc<Line<'static>>]) -> BTreeSet<String> {
    lines
        .iter()
        .flat_map(|line| {
            line.style.groups.iter().chain(
                line.spans.iter().flat_map(|span| span.style.groups.iter()),
            )
        })
        .map(String::as_str)
        .chain(["ui.surface"])
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect()
}
fn document_root(children: Vec<u64>) -> Node {
    Node {
        id: 1,
        click: None,
        highlight: Some("ui.surface".into()),
        geometry: Geometry::default(),
        content: Content::Column { children, gap: 0 },
    }
}
fn text_node(id: u64, lines: &[Arc<Line<'static>>]) -> Node {
    let mut runs = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            runs.push(Run {
                text: "\n".into(),
                highlight: None,
                groups: vec![],
            });
        }
        for span in &line.spans {
            runs.push(Run {
                text: span.content.to_string(),
                highlight: None,
                groups: line
                    .style
                    .clone()
                    .patch(span.style.clone())
                    .groups
                    .as_ref()
                    .clone(),
            });
        }
    }
    let align = match lines.first().and_then(|line| line.alignment) {
        Some(ratatui::layout::Alignment::Center) => scene::Align::Center,
        Some(ratatui::layout::Alignment::Right) => scene::Align::End,
        _ => scene::Align::Start,
    };
    Node {
        id,
        click: None,
        highlight: None,
        geometry: Geometry {
            align,
            ..Geometry::default()
        },
        content: Content::Text {
            runs,
            overflow: lines
                .first()
                .map_or(Overflow::WordWrap, |line| line.overflow.clone()),
        },
    }
}
fn chunk_end(lines: &[Arc<Line<'static>>], start: usize) -> usize {
    use ratatui::layout::Alignment;
    let left = |line: &Line<'_>| {
        line.alignment.is_none_or(|align| align == Alignment::Left)
    };
    if !left(&lines[start]) {
        return start + 1;
    }
    let count = lines[start..]
        .iter()
        .take(64)
        .take_while(|line| left(line) && line.overflow == lines[start].overflow)
        .count();
    start + count
}
/// Keep the first shared source line at the same screen position.
pub(super) fn map_history_scroll(
    old: &WrappedLines,
    new: &WrappedLines,
    scroll: usize,
    height: usize,
) -> Option<usize> {
    let start = old.logical_line(scroll);
    let end = old.logical_line(scroll.saturating_add(height));
    for logical in start..=end {
        let Some(id) = old.source_line(logical).and_then(|line| line.history)
        else {
            continue;
        };
        let old_start = old.lines[..logical]
            .iter()
            .rposition(|line| line.history != Some(id))
            .map_or(0, |index| index + 1);
        let Some(new_start) =
            new.lines.iter().position(|line| line.history == Some(id))
        else {
            continue;
        };
        return Some(
            new.screen_line(new_start)
                .saturating_add(scroll)
                .saturating_sub(old.screen_line(old_start)),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_source_range_capacity_is_part_of_cache_charge() {
        let text = "x".repeat(4096);
        let mut ranges = Vec::with_capacity(8192);
        ranges.extend(
            (0..text.len()).map(|index| (index..index + 1, index..index + 1)),
        );
        let reserved = ranges.capacity()
            * std::mem::size_of::<(
                std::ops::Range<usize>,
                std::ops::Range<usize>,
            )>();
        let mut plain = WrappedLines::default();
        plain.update(1, 80, &[Line::raw(text.clone())]).unwrap();
        let mut mapped = Line::raw(text);
        mapped.source_map =
            Some(crate::scene::text::SourceMap { line: 0, ranges });
        let mut selected = WrappedLines::default();
        let mapped = Arc::new(vec![Arc::new(mapped)]);
        selected.update_shared(1, 80, &mapped).unwrap();
        assert_eq!(selected.cache_charge() - plain.cache_charge(), reserved);
        selected.update(2, 80, &[]).unwrap();
        assert_eq!(selected.cache_charge(), 0, "移除来源后释放全部计费");
    }
    use crate::scene::text::{Span, Style};
    #[test]
    fn embedded_newlines_keep_the_original_document_line_anchor() {
        let mut layout = WrappedLines::default();
        let lines = vec![Line::raw("first\nsecond\nthird"), Line::raw("last")];
        layout.update(1, 80, &lines).unwrap();
        assert_eq!(layout.row_height(0), 3);
        assert_eq!(layout.screen_line(1), 3);
        assert_eq!(layout.logical_line(2), 0);
        assert_eq!(layout.logical_line(3), 1);
        let theme = crate::components::theme_provider::default_theme()
            .compile(0)
            .unwrap();
        let cells = layout.paint(Rect::new(0, 0, 80, 4), 0, 0, &theme);
        for (row, expected) in
            ["first", "second", "third", "last"].into_iter().enumerate()
        {
            let text = (0..80)
                .map(|x| cells[(x, row as u16)].symbol())
                .collect::<String>();
            assert!(text.starts_with(expected));
        }
    }
    #[test]
    fn long_history_reuses_text_pages_and_rejects_failed_candidates_atomically()
    {
        let mut lines = vec![Line::raw("stable history 中文"); 10_000];
        let mut layout = WrappedLines::default();
        layout.update(1, 80, &lines).unwrap();
        assert!(layout.tree.len() < 200, "源行必须分页，不能创建上万个节点");
        let node = layout.tree.node(layout.ids[0]).unwrap().clone();
        let flow = layout.layout.as_ref().unwrap().text[&layout.ids[0]].clone();
        lines.push(Line::raw("new tail"));
        layout.update(2, 80, &lines).unwrap();
        assert!(Arc::ptr_eq(&node, layout.tree.node(layout.ids[0]).unwrap()));
        assert!(Arc::ptr_eq(
            &flow,
            &layout.layout.as_ref().unwrap().text[&layout.ids[0]]
        ));
        let previous = layout.snapshot(80);
        let invalid = vec![Line::raw("x".repeat(131_073))];
        assert!(layout.update(3, 1, &invalid).is_err());
        assert_eq!(layout.snapshot(80), previous);
        assert!(layout.current(2));
        layout.update(4, 80, &lines).unwrap();
        assert_eq!(
            layout.snapshot(80),
            previous,
            "未改变内容只推进Buffer标记，不重算几何"
        );
    }
    use ratatui::{
        buffer::Buffer,
        layout::Rect,
        widgets::{Paragraph, Widget, Wrap},
    };
    #[test]
    fn indexed_view_matches_bounded_rows_for_unicode_styles_whitespace_and_all_scroll_positions()
     {
        let lines = vec![
            Line::from("hello world 中文 emoji 👩‍💻"),
            Line::from("     indent and spaces  "),
            Line::from(""),
            Line::from(vec![
                Span::styled("coloured 中文", Style::group("diagnostic.error")),
                Span::raw(" trailing words"),
            ]),
            Line::from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            Line::from("last"),
        ];
        let theme = crate::components::theme_provider::default_theme()
            .compile(0)
            .unwrap();
        for width in [1, 2, 7, 12, 25] {
            // Paragraph的宽字边界本身会越界；只用它绘制已受约束的独立行。
            // 此处逐源行排版作为分页索引的对照，检查每一个滚动位置及样式。
            let native = lines
                .iter()
                .flat_map(|line| {
                    let source = [Arc::new(line.clone())];
                    let tree = Tree::default()
                        .apply_document(
                            Batch {
                                revision: 0,
                                edits: vec![
                                    Edit::Put {
                                        node: text_node(2, &source),
                                    },
                                    Edit::Root { id: 2 },
                                ],
                            },
                            &document_groups(&source),
                        )
                        .unwrap();
                    let full = scene::layout::Engine::default()
                        .layout(
                            &tree,
                            Rect::new(0, 0, width, u16::MAX),
                            &BTreeMap::new(),
                        )
                        .unwrap();
                    full.text[&2]
                        .iter()
                        .map(|row| {
                            assert!(row.width <= width);
                            ratatui::text::Line::from(
                                row.fragments
                                    .iter()
                                    .map(|fragment| {
                                        let style =
                                            fragment.groups.iter().fold(
                                                ratatui::style::Style::default(
                                                ),
                                                |style, group| {
                                                    style.patch(
                                                        theme.style(group),
                                                    )
                                                },
                                            );
                                        ratatui::text::Span::styled(
                                            fragment.text.clone(),
                                            style,
                                        )
                                    })
                                    .collect::<Vec<_>>(),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            let mut layout = WrappedLines::default();
            layout.update(1, width, &lines).unwrap();
            assert_eq!(layout.count(), native.len());
            for scroll in 0..layout.count() {
                let area = Rect::new(0, 0, width, 4);
                let mut expected = Buffer::empty(area);
                Paragraph::new(native.clone())
                    .style(theme.style("ui.surface"))
                    .scroll((scroll as u16, 0))
                    .render(area, &mut expected);
                let actual = layout.paint(area, scroll, 0, &theme);
                assert_eq!(actual, expected, "width={width}, scroll={scroll}");
            }
        }
    }
    #[test]
    fn append_replace_and_shrink_invalidate_only_changed_suffix() {
        let mut layout = WrappedLines::default();
        let mut lines = vec![Line::from("fixed history"), Line::from("tail")];
        layout.update(1, 10, &lines).unwrap();
        lines[1] = Line::from("tail streaming longer and longer");
        layout.update(2, 10, &lines).unwrap();
        assert_eq!(
            layout.count(),
            Paragraph::new(
                lines
                    .iter()
                    .map(|line| line.resolve(
                        &crate::components::theme_provider::default_theme()
                            .compile(0)
                            .unwrap()
                    ))
                    .collect::<Vec<_>>()
            )
            .wrap(Wrap { trim: false })
            .line_count(10)
        );
        lines.truncate(1);
        layout.update(3, 10, &lines).unwrap();
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(layout.count(), 2);
    }
}

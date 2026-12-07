//! 复用scene真实排版的字素范围；只访问命中页和可见屏幕行。
use super::*;
use crate::framework::SourcePoint;

impl WrappedLines {
    pub(crate) fn source_prefix(&self, index: usize) -> u64 {
        index
            .checked_sub(1)
            .and_then(|i| self.source_hashes.get(i))
            .copied()
            .unwrap_or(0)
    }
    /// 借用逻辑源行；读取选择只在明确复制时构造输出字节。
    pub(crate) fn source_line(&self, line: usize) -> Option<&Line<'static>> {
        self.lines.get(line).map(AsRef::as_ref)
    }
    /// 只枚举指定屏幕行的真实字素，返回源坐标及终端列。
    pub(crate) fn source_cells(
        &self,
        screen: usize,
    ) -> Vec<(SourcePoint, u16, u16)> {
        let logical = self.logical_line(screen);
        let index = self.chunks.partition_point(|r| r.end <= logical);
        let Some(range) = self.chunks.get(index) else {
            return vec![];
        };
        let Some(layout) = &self.layout else {
            return vec![];
        };
        let id = self.ids[index];
        let start_row = self.screen_line(range.start);
        let Some(row) = layout.text[&id].get(screen.saturating_sub(start_row))
        else {
            return vec![];
        };
        let mut offsets = vec![0];
        for line in &self.lines[range.clone()] {
            let bytes =
                line.spans.iter().map(|s| s.content.len()).sum::<usize>();
            offsets.push(offsets.last().unwrap() + bytes + 1);
        }
        row.sources
            .iter()
            .filter_map(|cell| {
                let local = offsets
                    .partition_point(|b| *b <= cell.bytes.start)
                    .saturating_sub(1)
                    .min(range.len().saturating_sub(1));
                let line = range.start + local;
                let byte = cell.bytes.start.saturating_sub(offsets[local]);
                let point = match &self.lines[line].source_map {
                    Some(map) => {
                        let (line, byte) = map.point(byte)?;
                        SourcePoint { line, byte }
                    }
                    None => SourcePoint { line, byte },
                };
                Some((point, cell.column, cell.width))
            })
            .collect()
    }
    /// 鼠标两半宽字都命中同一字素；行尾命中最后完整字素。
    pub(crate) fn source_hit(
        &self,
        row: usize,
        column: u16,
    ) -> Option<SourcePoint> {
        let cells = self.source_cells(row);
        cells
            .iter()
            .find(|(_, x, width)| column < x.saturating_add(*width))
            .or_else(|| cells.last())
            .map(|cell| cell.0)
            .or_else(|| {
                self.source_line(self.logical_line(row))
                    .filter(|line| line.source_map.is_none())
                    .map(|_| SourcePoint {
                        line: self.logical_line(row),
                        byte: 0,
                    })
            })
    }
    /// 源锚点映射回当前宽度的逻辑行，不扫描离屏历史。
    pub(crate) fn source_screen_line(&self, source: usize) -> usize {
        self.source_rows.get(&source).copied().map_or_else(
            || self.screen_line(source),
            |line| self.screen_line(line),
        )
    }
}

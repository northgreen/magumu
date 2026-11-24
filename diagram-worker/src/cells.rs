//! 按终端显示列寻址的字素画布；宽字的续列不输出额外空格
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// 每格保存完整字素，空串仅表示宽字续列
pub(super) struct Canvas {
    rows: Vec<Vec<String>>,
    connections: Vec<Vec<u8>>,
}

impl Canvas {
    /// 标签只占未使用单元格，不能擦掉框、箭头或其他标签
    pub fn vacant(&self, x: usize, y: usize, width: usize) -> bool {
        self.rows
            .get(y)
            .and_then(|r| r.get(x..x + width))
            .is_some_and(|cells| cells.iter().all(|s| s == " "))
    }
    /// 分配已经过调用方限额检查的矩形画布
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            rows: vec![vec![" ".into(); width]; height],
            connections: vec![vec![0; width]; height],
        }
    }

    /// 写入文字；越界返回失败，绝不静默裁掉标签
    pub fn text(&mut self, mut x: usize, y: usize, text: &str) -> Result<(), ()> {
        let row = self.rows.get_mut(y).ok_or(())?;
        for glyph in text.graphemes(true) {
            let width = glyph.width();
            if width == 0 || x + width > row.len() {
                return Err(());
            }
            row[x] = glyph.into();
            self.connections[y][x..x + width].fill(0);
            for cell in &mut row[x + 1..x + width] {
                cell.clear();
            }
            x += width;
        }
        Ok(())
    }

    /// 根据邻接位合并直线、转角与分叉，避免后画的边抹掉先画的边
    pub fn line(&mut self, x: usize, y: usize, mask: u8) -> Result<(), ()> {
        let cell = self.rows.get_mut(y).and_then(|r| r.get_mut(x)).ok_or(())?;
        // 端点的单向位不能从│或─反推，否则下次合并会多出假分支
        let connection = &mut self.connections[y][x];
        *connection |= mask;
        *cell = match *connection {
            1..=3 => "│",
            4 | 8 | 12 => "─",
            10 => "┌",
            6 => "┐",
            9 => "└",
            5 => "┘",
            11 => "├",
            7 => "┤",
            14 => "┬",
            13 => "┴",
            _ => "┼",
        }
        .into();
        Ok(())
    }

    /// 保留坐标原点，仅移除每行右侧及画布末尾未使用空间
    pub fn finish(self) -> String {
        let mut rows: Vec<_> = self
            .rows
            .into_iter()
            .map(|row| row.concat().trim_end().to_owned())
            .collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_masks_do_not_invent_extra_branches() {
        let mut canvas = Canvas::new(1, 1);
        canvas.line(0, 0, 1).unwrap();
        canvas.line(0, 0, 4 | 8).unwrap();
        assert_eq!(canvas.finish(), "┴");
    }

    #[test]
    fn wide_graphemes_keep_the_following_column_fixed() {
        let mut canvas = Canvas::new(7, 1);
        canvas.text(0, 0, "中文é").unwrap();
        canvas.text(6, 0, "│").unwrap();
        let text = canvas.finish();
        assert_eq!(text, "中文é │");
        assert_eq!(text.width(), 7);
    }
}

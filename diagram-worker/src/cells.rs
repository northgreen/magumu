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
    pub fn text(
        &mut self,
        mut x: usize,
        y: usize,
        text: &str,
    ) -> Result<(), ()> {
        let row = self.rows.get_mut(y).ok_or(())?;
        let end = x.checked_add(text.width()).ok_or(())?;
        if end > row.len()
            || row.get(x).is_some_and(String::is_empty)
            || row.get(end).is_some_and(String::is_empty)
        {
            return Err(());
        }
        // unicode-width也会把跨字素的阿拉伯连字合并计宽；把这些字素
        // 存在同一个显示单元中，保证整串测宽与写入推进一致。
        let mut units: Vec<String> = Vec::new();
        for glyph in text.graphemes(true) {
            if let Some(previous) = units.last_mut() {
                let joined = format!("{previous}{glyph}");
                if joined.width() != previous.width() + glyph.width() {
                    *previous = joined;
                    continue;
                }
            }
            units.push(glyph.into());
        }
        for glyph in units {
            let width = glyph.width();
            if width == 0 || x + width > row.len() {
                return Err(());
            }
            row[x] = glyph;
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
        // 线条不能拆开宽字；调用方必须改道，不能发布列坐标漂移的结果。
        if cell.is_empty() || cell.width() > 1 {
            return Err(());
        }
        // 端点的单向位不能从│或─反推，否则下次合并会多出假分支
        let connection = &mut self.connections[y][x];
        // text绘制的框线尚无邻接记录；跨子图侧边时保留原边框笔画。
        if *connection == 0 {
            *connection = match cell.as_str() {
                "│" => 3,
                "─" => 12,
                "╔" | "┌" | "╭" => 10,
                "╗" | "┐" | "╮" => 6,
                "╚" | "└" | "╰" => 9,
                "╝" | "┘" | "╯" => 5,
                _ => 0,
            };
        }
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

    #[test]
    fn partial_wide_cell_overwrites_are_rejected() {
        let mut canvas = Canvas::new(5, 1);
        canvas.text(1, 0, "中文").unwrap();
        assert!(canvas.line(1, 0, 3).is_err());
        assert!(canvas.line(2, 0, 3).is_err());
        assert!(canvas.text(2, 0, "x").is_err());
        assert!(canvas.text(1, 0, "x").is_err());
        assert_eq!(canvas.finish(), " 中文");
    }

    #[test]
    fn contextual_ligatures_use_the_whole_strings_width() {
        let mut canvas = Canvas::new(5, 1);
        canvas.text(0, 0, "لالا").unwrap();
        canvas.text(4, 0, "│").unwrap();
        assert_eq!(canvas.finish(), "لالا  │");
    }
}

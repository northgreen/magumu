//! 在解析阶段绑定Markdown原始逻辑行；绘制与复制阶段不重新解析Markdown。
use super::*;
impl Formatter {
    pub(super) fn touch_source(&mut self) {
        let range = self.event_range.clone();
        let start = self.raw[..range.start].rfind('\n').map_or(0, |i| i + 1);
        let end = self.raw[range.end..]
            .find('\n')
            .map_or(self.raw.len(), |i| range.end + i);
        self.line_range = Some(match self.line_range.take() {
            Some(old) => old.start.min(start)..old.end.max(end),
            None => start..end,
        });
    }
    pub(super) fn bind_code_source(&self, lines: &mut [Line<'static>]) {
        let range = self.code_range.clone();
        let source = &self.raw[range.clone()];
        let mut offset = source.find('\n').map_or(0, |i| i + 1);
        for line in lines {
            let end = source[offset..]
                .find('\n')
                .map_or(source.len(), |i| offset + i);
            line.raw_source = Some(crate::scene::text::RawSource {
                text: self.raw.clone(),
                range: range.start + offset..range.start + end,
            });
            // 着色器保持原代码缩进；只跳过当前逻辑源行，不搜索相同正文。
            offset = (end + 1).min(source.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parser_binds_chinese_markup_and_indented_code_to_original_lines() {
        let source = "## 标题 **粗体**\n\n```rust\n  let value = 1;\n    中文();\n```";
        let blocks = render_mode(source, false);
        let lines = blocks
            .iter()
            .flat_map(|b| b.source_lines())
            .collect::<Vec<_>>();
        let heading = lines
            .iter()
            .find(|line| line.to_string().contains("标题"))
            .unwrap();
        let raw = heading.raw_source.as_ref().unwrap();
        assert_eq!(&raw.text[raw.range.clone()], "## 标题 **粗体**");
        let code = lines
            .iter()
            .find(|line| line.to_string().contains("let value"))
            .unwrap();
        assert_eq!(code.to_string(), "  let value = 1;");
        let raw = code.raw_source.as_ref().unwrap();
        assert_eq!(&raw.text[raw.range.clone()], "  let value = 1;");
        let title = lines
            .iter()
            .find(|line| line.to_string() == "┌ rust")
            .unwrap();
        assert_eq!(title.copy_range, Some(0..0));
    }
}

//! 将零单元格差异保持为零终端输出；光标状态独立于内容差异。
use ratatui::{
    backend::{Backend, ClearType, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
};

pub(super) struct QuietBackend<B> {
    inner: B,
    hidden: Option<bool>,
    cursor: Option<Position>,
}
impl<B> QuietBackend<B> {
    pub(super) fn new(inner: B) -> Self {
        Self {
            inner,
            hidden: None,
            cursor: None,
        }
    }
    /// 外部编辑器直接拥有终端后，下一帧重新声明光标状态。
    pub(super) fn invalidate(&mut self) {
        self.hidden = None;
        self.cursor = None;
    }
}
impl<B: Backend> Backend for QuietBackend<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut content = content.peekable();
        if content.peek().is_none() {
            return Ok(());
        }
        self.cursor = None;
        self.inner.draw(content)
    }
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        if self.hidden != Some(true) {
            self.inner.hide_cursor()?;
            self.hidden = Some(true);
        }
        Ok(())
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        if self.hidden != Some(false) {
            self.inner.show_cursor()?;
            self.hidden = Some(false);
        }
        Ok(())
    }
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        let cursor = self.inner.get_cursor_position()?;
        self.cursor = Some(cursor);
        Ok(cursor)
    }
    fn set_cursor_position<P: Into<Position>>(
        &mut self,
        position: P,
    ) -> Result<(), Self::Error> {
        let position = position.into();
        if self.cursor != Some(position) {
            self.inner.set_cursor_position(position)?;
            self.cursor = Some(position);
        }
        Ok(())
    }
    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.cursor = None;
        self.inner.append_lines(n)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.cursor = None;
        self.inner.clear()
    }
    fn clear_region(
        &mut self,
        clear_type: ClearType,
    ) -> Result<(), Self::Error> {
        self.cursor = None;
        self.inner.clear_region(clear_type)
    }
    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::CrosstermBackend;
    use std::{cell::RefCell, io::Write, rc::Rc};

    #[derive(Clone, Default)]
    struct Output(Rc<RefCell<Vec<u8>>>);
    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Output {
        fn len(&self) -> usize {
            self.0.borrow().len()
        }
    }

    #[test]
    fn empty_diff_and_unchanged_cursor_emit_zero_bytes() {
        let output = Output::default();
        let mut backend =
            QuietBackend::new(CrosstermBackend::new(output.clone()));
        backend.hide_cursor().unwrap();
        let before = output.len();
        for _ in 0..5 {
            backend.draw(std::iter::empty()).unwrap();
            backend.hide_cursor().unwrap();
            backend.flush().unwrap();
        }
        assert_eq!(output.len(), before);
        backend.show_cursor().unwrap();
        backend.set_cursor_position((2, 3)).unwrap();
        let before = output.len();
        backend.show_cursor().unwrap();
        backend.set_cursor_position((2, 3)).unwrap();
        assert_eq!(output.len(), before);
        let cell = Cell::new("x");
        backend.draw(std::iter::once((2, 3, &cell))).unwrap();
        assert!(output.len() > before);
        let before = output.len();
        backend.set_cursor_position((2, 3)).unwrap();
        assert!(output.len() > before);
        backend.invalidate();
        let before = output.len();
        backend.show_cursor().unwrap();
        assert!(output.len() > before);
    }
}

//! 单表单表面：字段文字、选择项和真实编辑光标共用字素布局。
use super::*;
use crate::editor::Editor;
use ratatui::{
    Frame,
    layout::Rect,
    widgets::{Block, Paragraph},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// 留出水平两格、垂直一格；小尺寸仍保留一个内容单元格。
fn padded(area: Rect) -> Rect {
    let x = 2.min(area.width.saturating_sub(1) / 2);
    let y = 1.min(area.height.saturating_sub(1) / 2);
    Rect::new(
        area.x + x,
        area.y + y,
        area.width.saturating_sub(x * 2),
        area.height.saturating_sub(y * 2),
    )
}

struct FieldRows {
    lines: Vec<String>,
    targets: Vec<(usize, Option<usize>, usize)>,
    caret: Option<(usize, usize)>,
    focus: usize,
}

struct FormGeometry {
    body: Rect,
    label_width: usize,
    rows: FieldRows,
    scroll: usize,
}

fn cursor_at(
    editor: &Editor,
    width: usize,
    column: usize,
    row: usize,
) -> usize {
    let positions = editor
        .text
        .grapheme_indices(true)
        .map(|(byte, _)| byte)
        .chain(std::iter::once(editor.text.len()))
        .collect::<Vec<_>>();
    let mut probe = editor.clone();
    let end = positions.partition_point(|byte| {
        probe.cursor = *byte;
        let (x, y) = probe.position(width);
        (y, x) <= (row, column)
    });
    positions[end.saturating_sub(1)]
}

impl Form {
    fn label_width(&self, width: usize) -> usize {
        self.fields
            .iter()
            .map(|field| field.label.width() + 3)
            .max()
            .unwrap_or(0)
            .min(width / 2)
    }

    fn geometry(&self, area: Rect, editor: &Editor) -> FormGeometry {
        let inner = padded(area);
        let chrome = u16::from(inner.height >= 4);
        let body = Rect::new(
            inner.x,
            inner.y + chrome,
            inner.width,
            inner.height.saturating_sub(chrome * 2),
        );
        let rows = self.field_rows(body.width as usize, editor);
        let scroll = rows
            .focus
            .saturating_sub((body.height as usize).saturating_sub(1));
        FormGeometry {
            body,
            label_width: self.label_width(body.width as usize),
            rows,
            scroll,
        }
    }

    fn field_rows(&self, width: usize, editor: &Editor) -> FieldRows {
        let width = width.max(1);
        let label_width = self.label_width(width);
        let text_width = width.saturating_sub(label_width).max(1);
        let mut rows = FieldRows {
            lines: vec![],
            targets: vec![],
            caret: None,
            focus: 0,
        };
        for (index, field) in self.fields.iter().enumerate() {
            let active = index == self.active;
            let start = rows.lines.len();
            let label =
                format!("{}{}：", if active { "›" } else { " " }, field.label);
            // 标签也沿共享字素布局裁切，宽字保持完整。
            let mut label_editor = Editor::default();
            label_editor.insert(&label);
            let label = if label_width == 0 {
                String::new()
            } else {
                label_editor
                    .wrapped_lines(label_width)
                    .into_iter()
                    .next()
                    .unwrap_or_default()
            };
            let prefix = format!(
                "{}{}",
                label,
                " ".repeat(label_width.saturating_sub(label.width()))
            );
            let value = if active { editor } else { &field.editor };
            let choice = !field.choices.is_empty();
            let values = if choice {
                vec![
                    field
                        .choices
                        .iter()
                        .filter(|(id, _)| field.selected.contains(id))
                        .map(|(_, label)| label.as_str())
                        .collect::<Vec<_>>()
                        .join("、"),
                ]
            } else {
                value.wrapped_lines(text_width)
            };
            for (line, text) in values.iter().enumerate() {
                rows.targets.push((index, None, line));
                rows.lines.push(format!(
                    "{}{}",
                    if line == 0 {
                        prefix.clone()
                    } else {
                        " ".repeat(label_width)
                    },
                    text
                ));
            }
            if !active {
                continue;
            }
            rows.focus = start;
            if choice {
                self.choice_rows(field, label_width, &mut rows);
            } else {
                let (col, row) = value.position(text_width);
                rows.caret = Some((label_width + col, start + row));
                rows.focus = start + row;
            }
        }
        rows
    }

    fn choice_rows(&self, field: &Field, indent: usize, rows: &mut FieldRows) {
        // 将选择列表限制在当前字段附近，其他字段保留自己的位置。
        let start = field.cursor.saturating_sub(3);
        for (index, (id, label)) in
            field.choices.iter().enumerate().skip(start).take(7)
        {
            if index == field.cursor {
                rows.focus = rows.lines.len();
            }
            rows.lines.push(format!(
                "{}{} [{}] {} #{}",
                " ".repeat(indent),
                if index == field.cursor { "›" } else { " " },
                if field.selected.contains(id) {
                    "✓"
                } else {
                    " "
                },
                label,
                id
            ));
            rows.targets.push((self.active, Some(index), 0));
        }
    }
}

impl Ui {
    fn group_geometry(&self, id: WindowId, area: Rect) -> Option<FormGeometry> {
        let window = self.desktop.window(id)?;
        let Page::Form(form) = self.groups.pages.get(&window.buffer)? else {
            return None;
        };
        let mut editor = self
            .desktop
            .buffer(window.buffer)?
            .content
            .pane
            .as_ref()?
            .editor
            .clone();
        editor.cursor = window.viewport.cursor.min(editor.text.len());
        Some(form.geometry(area, &editor))
    }

    pub(crate) fn group_form_viewport(
        &self,
        id: WindowId,
        area: Rect,
    ) -> Option<Viewport> {
        let geometry = self.group_geometry(id, area)?;
        let mut viewport = self.desktop.window(id)?.viewport.clone();
        viewport.scroll = geometry.scroll.min(u16::MAX as usize) as u16;
        Some(viewport)
    }

    pub(crate) fn group_form_vertical(&mut self, down: bool) -> bool {
        let Some(id) = self.desktop.focused() else {
            return false;
        };
        let Some(area) = self
            .desktop
            .arrange(self.last_area)
            .into_iter()
            .find(|p| p.window == id)
            .map(|p| p.area)
        else {
            return false;
        };
        let Some(geometry) = self.group_geometry(id, area) else {
            return false;
        };
        let Some(Page::Form(form)) = self.group_page() else {
            return false;
        };
        if !form.fields[form.active].choices.is_empty() {
            return false;
        }
        let width = (geometry.body.width as usize)
            .saturating_sub(geometry.label_width)
            .max(1);
        let editor = &self.pane_ref().unwrap().editor;
        let (column, row) = editor.position(width);
        let row = if down { row + 1 } else { row.saturating_sub(1) };
        let cursor = cursor_at(editor, width, column, row);
        self.pane().editor.cursor = cursor;
        self.desktop.viewport_mut(id).unwrap().cursor = cursor;
        self.group_form_sync();
        true
    }

    pub(crate) fn group_form_click(
        &mut self,
        id: WindowId,
        x: u16,
        y: u16,
    ) -> Result<bool> {
        let Some(area) = self
            .desktop
            .arrange(self.last_area)
            .into_iter()
            .find(|p| p.window == id)
            .map(|p| p.area)
        else {
            return Ok(false);
        };
        let Some(geometry) = self.group_geometry(id, area) else {
            return Ok(false);
        };
        if !geometry.body.contains((x, y).into()) {
            return Ok(true);
        }
        let row = geometry.scroll + (y - geometry.body.y) as usize;
        let Some(&(field, choice, text_row)) = geometry.rows.targets.get(row)
        else {
            return Ok(true);
        };
        self.focus_window(id)?;
        while matches!(self.group_page(), Some(Page::Form(form))
            if form.active != field)
        {
            self.group_field_action("group.field.next")?;
        }
        if let Some(choice) = choice {
            let buffer = self.desktop.window(id).unwrap().buffer;
            if let Some(Page::Form(form)) = self.groups.pages.get_mut(&buffer) {
                form.fields[field].cursor = choice;
            }
            self.group_field_action("group.pick.toggle")?;
        } else {
            let width = (geometry.body.width as usize)
                .saturating_sub(geometry.label_width)
                .max(1);
            let column = (x - geometry.body.x) as usize;
            let cursor = cursor_at(
                &self.pane_ref().unwrap().editor,
                width,
                column.saturating_sub(geometry.label_width),
                text_row,
            );
            self.pane().editor.cursor = cursor;
            self.desktop.viewport_mut(id).map_err(failure)?.cursor = cursor;
            self.group_form_sync();
        }
        Ok(true)
    }

    pub(crate) fn render_group_form(
        &self,
        frame: &mut Frame,
        id: WindowId,
        area: Rect,
    ) -> bool {
        let Some(window) = self.desktop.window(id) else {
            return false;
        };
        let Some(Page::Form(form)) = self.groups.pages.get(&window.buffer)
        else {
            return false;
        };
        let Some(pane) = self
            .desktop
            .buffer(window.buffer)
            .and_then(|buffer| buffer.content.pane.as_ref())
        else {
            return false;
        };
        let theme = crate::render::theme(self);
        let surface = theme.style("command.surface");
        frame.render_widget(Block::default().style(surface), area);
        let inner = padded(area);
        if inner.is_empty() {
            return true;
        }
        let chrome = u16::from(inner.height >= 4);
        if chrome > 0 {
            frame.render_widget(
                Paragraph::new(format!(
                    "{} · {}/{} · r{}",
                    form.fields[form.active].label,
                    form.active + 1,
                    form.fields.len(),
                    form.revision
                ))
                .style(theme.style("ui.muted")),
                Rect::new(inner.x, inner.y, inner.width, 1),
            );
            let help = if form.fields[form.active].choices.is_empty() {
                "Tab/Shift+Tab切项 · Enter提交 · Esc返回 · Ctrl+r刷新"
            } else {
                "↑↓移动 · Space选择 · Tab切项 · Enter提交 · Esc返回"
            };
            let footer = if self.message.is_empty() {
                help
            } else {
                &self.message
            };
            frame.render_widget(
                Paragraph::new(footer).style(theme.style("ui.muted")),
                Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
            );
        }
        let mut editor = pane.editor.clone();
        editor.cursor = window.viewport.cursor.min(editor.text.len());
        while !editor.text.is_char_boundary(editor.cursor) {
            editor.cursor -= 1;
        }
        let FormGeometry {
            body, rows, scroll, ..
        } = form.geometry(area, &editor);
        let visible = rows
            .lines
            .iter()
            .skip(scroll)
            .take(body.height as usize)
            .cloned()
            .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(visible.join("\n")).style(surface),
            body,
        );
        if self.desktop.focused() == Some(id)
            && let Some((col, row)) = rows.caret
            && row >= scroll
            && row < scroll + body.height as usize
        {
            frame.set_cursor_position((
                body.x + (col as u16).min(body.width.saturating_sub(1)),
                body.y + (row - scroll) as u16,
            ));
        }
        true
    }
}

#[cfg(test)]
#[path = "form_view_tests.rs"]
mod form_view_tests;

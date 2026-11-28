//! 真实排版与Window状态回归；复制断言源字节而非终端填充格。
use super::*;
use crate::{AppBuffer, framework::*, render::wrapped::WrappedLines, scene::text::Line};
use ratatui::layout::Rect;

fn fixture(width: u16, lines: &[&str]) -> (Ui, WindowId) {
    let mut ui = Ui::empty(magumu_agent::Snapshot::default());
    ui.last_area = Rect::new(0, 0, width + 2, 10);
    let tab = ui.desktop.create_tab("test");
    let mut content = AppBuffer::extension();
    content.lines = lines
        .iter()
        .map(|line| Line::raw((*line).to_owned()))
        .collect();
    let buffer = ui.desktop.create_buffer("output", content);
    let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    refresh(&mut ui, window, width);
    (ui, window)
}
fn refresh(ui: &mut Ui, window: WindowId, width: u16) {
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let source = ui.desktop.buffer(buffer).unwrap();
    let mut layout = WrappedLines::default();
    layout
        .update(source.revision, width, &source.content.lines)
        .unwrap();
    ui.wrap_cache
        .borrow_mut()
        .insert((buffer, width, 0), layout);
}
#[test]
fn graphemes_newlines_resize_and_streaming_keep_source_bytes() {
    let (mut ui, window) = fixture(9, &["中👩‍💻e\u{301}文", "  缩进\t代码"]);
    execute(&mut ui, "output.visual").unwrap();
    execute(&mut ui, "output.right").unwrap();
    execute(&mut ui, "output.right").unwrap();
    assert_eq!(selected_text(&ui, window).unwrap(), "中👩‍💻e\u{301}");
    ui.last_area.width = 7;
    refresh(&mut ui, window, 5);
    assert!(valid(&ui, window));
    assert_eq!(selected_text(&ui, window).unwrap(), "中👩‍💻e\u{301}");
    let buffer = ui.desktop.window(window).unwrap().buffer;
    ui.desktop
        .update_buffer(buffer, |b| b.lines.push(Line::raw("追加")))
        .unwrap();
    refresh(&mut ui, window, 5);
    assert!(valid(&ui, window));
    execute(&mut ui, "output.down").unwrap();
    execute(&mut ui, "output.end").unwrap();
    assert_eq!(
        selected_text(&ui, window).unwrap(),
        "中👩‍💻e\u{301}文\n  缩进\t代码"
    );
}
#[test]
fn window_selection_is_independent_and_retirement_rebinding_invalidate() {
    let (mut ui, first) = fixture(40, &["first", "second"]);
    execute(&mut ui, "output.lines").unwrap();
    execute(&mut ui, "output.down").unwrap();
    assert_eq!(selected_text(&ui, first).unwrap(), "first\nsecond\n");
    let original = ui.desktop.window(first).unwrap().clone();
    let second = ui
        .desktop
        .add_tiled(original.tab, original.buffer, true)
        .unwrap();
    assert_eq!(
        ui.desktop.window(second).unwrap().output_selection.mode,
        OutputMode::Browse
    );
    ui.desktop
        .buffer_mut(original.buffer)
        .unwrap()
        .content
        .offline = true;
    assert!(!valid(&ui, first));
    assert!(selected_text(&ui, first).is_err());
    ui.desktop.bind(first, original.buffer).unwrap();
    assert_eq!(
        ui.desktop.window(first).unwrap().output_selection.mode,
        OutputMode::Browse
    );
}
#[test]
fn mouse_wide_halves_share_source_and_highlight_cells() {
    use crossterm::event::*;
    let (mut ui, window) = fixture(10, &["中👩‍💻a"]);
    ui.appearance = None;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), 2),
        (MouseEventKind::Drag(MouseButton::Left), 4),
        (MouseEventKind::Up(MouseButton::Left), 4),
    ] {
        assert!(mouse(
            &mut ui,
            MouseEvent {
                kind,
                column,
                row: 1,
                modifiers: KeyModifiers::NONE,
            }
        ));
    }
    assert_eq!(selected_text(&ui, window).unwrap(), "中👩‍💻");
    assert!(!ui.desktop.window(window).unwrap().output_selection.dragging);
    execute(&mut ui, "output.clear").unwrap();
    assert!(!valid(&ui, window));
}
#[test]
fn deletion_rejects_old_source_and_blank_lists_stay_safe() {
    let (mut ui, window) = fixture(20, &["original"]);
    execute(&mut ui, "output.visual").unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    ui.desktop
        .update_buffer(buffer, |b| b.lines[0] = Line::raw("replaced"))
        .unwrap();
    refresh(&mut ui, window, 20);
    assert!(!valid(&ui, window));
    assert!(execute(&mut ui, "output.right").is_err());
    ui.desktop
        .update_buffer(buffer, |b| b.lines.clear())
        .unwrap();
    refresh(&mut ui, window, 20);
    assert!(execute(&mut ui, "output.visual").is_err());
}

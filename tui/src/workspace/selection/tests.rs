//! 真实排版与 Window 状态回归；复制断言源字节，终端填充格单独验证。
use super::*;
use crate::{
    AppBuffer, framework::*, render::wrapped::WrappedLines, scene::text::Line,
};
use ratatui::layout::Rect;

fn fixture(width: u16, lines: &[&str]) -> (Ui, WindowId) {
    let mut ui = Ui::empty(magumu_orchestration::Snapshot::default());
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
    if source.content.blocks.is_empty() {
        layout
            .update(source.revision, width, &source.content.lines)
            .unwrap();
    } else {
        let mut blocks = crate::render::blocks::BlockLayout::default();
        let lines =
            blocks.update(source.revision, width, &source.content.blocks);
        layout
            .update_shared(source.revision, width, &lines)
            .unwrap();
        ui.block_layouts
            .borrow_mut()
            .insert((buffer, width), blocks.into());
    }
    ui.wrap_cache
        .borrow_mut()
        .insert((buffer, width, 0), layout.into());
    reconcile(ui);
}
#[test]
fn card_padding_wrap_tabs_and_markdown_raw_keep_original_sources() {
    use crate::components::document::NativeBlock;
    use crate::scene::text::{RawSource, Style};
    let (mut ui, window) = fixture(14, &[]);
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let raw: std::sync::Arc<str> = "**中文👩‍💻粗体**\n  let value = 1;".into();
    let mut first = Line::raw("中文👩‍💻粗体");
    first.raw_source = Some(RawSource {
        text: raw.clone(),
        range: 0.."**中文👩‍💻粗体**".len(),
    });
    let second = Line::raw("  缩进\t代码保持");
    ui.desktop
        .update_buffer(buffer, |content| {
            content.blocks = vec![NativeBlock {
                lines: vec![first, second].into(),
                card: Some((Style::group("user.surface"), 2)),
                ..Default::default()
            }];
        })
        .unwrap();
    refresh(&mut ui, window, 14);
    execute(&mut ui, "output.lines").unwrap();
    assert_eq!(selected_text(&ui, window).unwrap(), "中文👩‍💻粗体\n");
    assert_eq!(source_text(&ui, window).unwrap(), "**中文👩‍💻粗体**\n");
    execute(&mut ui, "output.down").unwrap();
    assert_eq!(
        selected_text(&ui, window).unwrap(),
        "中文👩‍💻粗体\n  缩进\t代码保持\n"
    );
    ui.last_area.width = 10;
    assert_eq!(
        selected_text(&ui, window).unwrap(),
        "中文👩‍💻粗体\n  缩进\t代码保持\n",
        "新的视觉宽度尚未排版时，当前修订的源选区仍可复制"
    );
    assert_eq!(
        source_text(&ui, window).unwrap(),
        "**中文👩‍💻粗体**\n  缩进\t代码保持\n"
    );
    refresh(&mut ui, window, 8);
    assert!(valid(&ui, window));
    assert_eq!(
        selected_text(&ui, window).unwrap(),
        "中文👩‍💻粗体\n  缩进\t代码保持\n"
    );
}
#[test]
fn graphemes_newlines_resize_and_streaming_keep_source_bytes() {
    let (mut ui, window) = fixture(9, &["中👩‍💻e\u{301}文", "  缩进\t代码"]);
    execute(&mut ui, "output.visual").unwrap();
    execute(&mut ui, "output.right").unwrap();
    execute(&mut ui, "output.right").unwrap();
    assert_eq!(selected_text(&ui, window).unwrap(), "中👩‍💻e\u{301}");
    ui.last_area.width = 7;
    assert_eq!(
        selected_text(&ui, window).unwrap(),
        "中👩‍💻e\u{301}",
        "普通文本也保留同修订源数据，不等待resize帧"
    );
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
        .add_tiled(ui.desktop.active_tab().unwrap(), original.buffer, true)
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
fn g4_window_mouse_wide_halves_share_source_and_highlight_cells() {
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
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn g4_window_single_click_and_zero_drag_stay_in_browse(column in 1u16..20) {
        use crossterm::event::*;
        let (mut ui, window) = fixture(24, &["abcdefghijklmnopqrstuvwx"]);
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            assert!(mouse(&mut ui, MouseEvent {
                kind,
                column,
                row: 1,
                modifiers: KeyModifiers::NONE,
            }));
            assert_eq!(
                ui.desktop.window(window).unwrap().output_selection.mode,
                OutputMode::Browse,
            );
        }
        assert!(!ui.desktop.window(window).unwrap().output_selection.dragging);
    }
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

//! 窗口视觉合同与管理页身份回归；真实按键走同一ActionRegistry本地路径
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_orchestration::{Agent, Snapshot};
use magumu_tui::framework::*;
use magumu_tui::{BufferKind, Ui, key_action, prepare, render};
use ratatui::{Terminal, backend::TestBackend, layout::Rect};

fn ui() -> Ui {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "宽字测试".into(),
            role: "reviewer".into(),
            model: "test/model".into(),
            workspace: ".".into(),
            session: 1,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    Ui::new(snapshot)
}
fn press(ui: &mut Ui, code: KeyCode) {
    key_action(ui, KeyEvent::new(code, KeyModifiers::NONE)).unwrap();
}
fn frame(ui: &mut Ui) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    prepare(ui, Rect::new(0, 0, 100, 30));
    terminal.draw(|f| render(f, ui)).unwrap().buffer.clone()
}

#[test]
fn selected_two_line_item_fills_blank_cells_and_wide_continuations() {
    let mut ui = ui();
    let window = ui
        .desktop
        .windows()
        .find(|w| {
            ui.desktop.active_member(w.id).is_some()
                && ui.desktop.buffer(w.buffer).unwrap().content.kind
                    == BufferKind::Agents
        })
        .unwrap()
        .id;
    ui.focus_window(window).unwrap();
    let cells = frame(&mut ui);
    let place = ui
        .desktop
        .arrange(cells.area)
        .into_iter()
        .find(|p| p.window == window)
        .unwrap();
    let rect = ui.desktop.window(window).unwrap().content_rect(place.area);
    let selected = cells[(rect.x, rect.y)].bg;
    for y in rect.y..rect.y + 2 {
        for x in rect.x..rect.right() {
            assert_eq!(cells[(x, y)].bg, selected, "({x},{y})背景孔洞");
        }
    }
    assert_ne!(selected, cells[(rect.x, rect.y + 2)].bg);
}

#[test]
fn shared_separators_are_reserved_and_never_hit_a_window() {
    let mut ui = ui();
    let bounds = Rect::new(0, 0, 100, 30);
    let lines = ui.desktop.separators(bounds);
    assert!(!lines.is_empty());
    for line in &lines {
        for place in ui.desktop.arrange(bounds) {
            assert!(line.intersection(place.area).is_empty());
        }
        assert_eq!(ui.desktop.hit_test(bounds, line.x, line.y), None);
    }
    let input = ui.desktop.focused().unwrap();
    let original = ui.desktop.window(input).unwrap().buffer;
    ui.split_focused(Axis::Horizontal).unwrap();
    assert_eq!(ui.desktop.window(input).unwrap().buffer, original);
    frame(&mut ui);
}

#[test]
fn buffer_manager_search_closes_only_selected_window_and_preserves_content() {
    let mut ui = ui();
    let editor = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(editor).unwrap().buffer;
    ui.insert_text("保留草稿");
    let extra = ui.split_focused(Axis::Horizontal).unwrap();
    let manager = ui.open_detail(BufferKind::Buffers, false).unwrap();
    frame(&mut ui);
    for c in format!("W{} ", extra.0).chars() {
        press(&mut ui, KeyCode::Char(c));
    }
    frame(&mut ui);
    press(&mut ui, KeyCode::Delete);
    assert!(ui.desktop.window(extra).is_none());
    assert!(ui.desktop.window(editor).is_some());
    assert_eq!(
        ui.desktop.buffer(buffer).unwrap().content.text(),
        "保留草稿"
    );
    assert_eq!(ui.desktop.focused(), Some(manager));
    frame(&mut ui);
    // 失效选择会明确拒绝，不能刷新后误关相邻窗口。
    assert!(
        key_action(&mut ui, KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE))
            .is_err()
    );
    assert!(ui.desktop.window(editor).is_some());
}

#[test]
fn nested_dim_is_visual_and_completion_never_enables_it() {
    let mut ui = ui();
    ui.insert_text("/mo");
    frame(&mut ui);
    let candidates = ui
        .desktop
        .windows()
        .find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Candidates
        })
        .unwrap();
    assert_eq!(candidates.options.backdrop, Backdrop::None);
    assert!(ui.desktop.modal().is_none());
    let first = ui.open_detail(BufferKind::Prompt, false).unwrap();
    let second = ui.open_detail(BufferKind::Buffers, false).unwrap();
    assert_eq!(
        ui.desktop.window(first).unwrap().options.backdrop,
        Backdrop::Dim
    );
    assert_eq!(
        ui.desktop.window(second).unwrap().options.backdrop,
        Backdrop::Dim
    );
    assert!(ui.desktop.modal().is_none());
}

#[test]
fn content_rect_reserves_only_enabled_decorations() {
    let mut ui = ui();
    let id = ui.desktop.focused().unwrap();
    let area = Rect::new(7, 11, 20, 8);
    for (border, title, expected) in [
        (true, true, Rect::new(8, 12, 18, 6)),
        (true, false, Rect::new(8, 12, 18, 6)),
        (false, true, Rect::new(7, 12, 20, 7)),
        (false, false, area),
    ] {
        ui.desktop
            .set_window_options(
                id,
                WindowOptions {
                    border,
                    title,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(ui.desktop.window(id).unwrap().content_rect(area), expected);
    }
}

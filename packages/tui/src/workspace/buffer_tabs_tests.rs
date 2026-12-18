//! 标签鼠标与动作共享状态路径，目录chrome点击只更新焦点。
use super::*;
use crate::render::buffer_tabs;
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use proptest::prelude::*;
use ratatui::layout::Rect;

fn click(ui: &mut Ui, x: u16, y: u16) {
    let event = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    if !selection::mouse(ui, event) {
        ui.click(x, y).unwrap();
    }
}

fn action(ui: &mut Ui, id: &str) -> Result<crate::actions::Outcome> {
    crate::actions::execute(ui, id, &serde_json::Value::Null)
}

fn select(ui: &mut Ui, index: usize) -> Result<crate::actions::Outcome> {
    crate::actions::execute(
        ui,
        "ui.buffer.select",
        &serde_json::json!({ "index": index }),
    )
}

fn fixture() -> (Ui, WindowId, WindowId, Vec<BufferId>) {
    let mut ui = Ui::new(Default::default());
    let tab = ui.desktop.create_tab("标签测试");
    ui.desktop.select_tab(tab).unwrap();
    let mut editor = AppBuffer::view(BufferKind::Editor, None);
    editor.pane.as_mut().unwrap().editor.insert("草稿abc");
    let draft = ui.desktop.create_buffer("草稿", editor);
    let mut text = AppBuffer::extension();
    text.lines = (0..120).map(|i| Line::raw(format!("阅读{i}"))).collect();
    let reader = ui.desktop.create_buffer("中👩‍💻", text.clone());
    let extra = ui.desktop.create_buffer("e\u{301}页", text);
    let ids = vec![draft, reader, extra];
    let window = ui.desktop.add_tiled(tab, draft, true).unwrap();
    ui.desktop
        .set_buffer_tabs(window, Some(ids.clone()))
        .unwrap();
    let other = ui.desktop.add_tiled(tab, reader, true).unwrap();
    ui.focus_window(window).unwrap();
    (ui, window, other, ids)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn mouse_and_ordinal_actions_preserve_reading_draft_and_identity(
        width in 80u16..180,
        height in 16u16..40,
        scroll in 1u16..60,
        cursor in 0usize..4,
    ) {
        let (mut ui, window, other, ids) = fixture();
        ui.pane().editor.cursor = "草稿abc".char_indices()
            .nth(cursor).map_or(0, |(byte, _)| byte);
        ui.save_cursor();
        let saved_cursor = ui.desktop.window(window).unwrap().viewport.cursor;
        select(&mut ui, 2).unwrap();
        ui.desktop.viewport_mut(window).unwrap().scroll = scroll;
        ui.desktop.viewport_mut(window).unwrap().follow = false;
        let anchor = ReadingAnchor {
            line: usize::from(scroll), row: 0, page: 0,
            mapped_scroll: scroll,
        };
        ui.desktop.set_reading_anchor(window, anchor.clone());
        let selected = OutputSelection {
            mode: OutputMode::Visual, buffer: Some(ids[1]),
            head: SourcePoint { line: 3, byte: 0 },
            ..Default::default()
        };
        *ui.desktop.output_selection_mut(window).unwrap() = selected.clone();
        select(&mut ui, 1).unwrap();
        prop_assert_eq!(ui.pane().editor.cursor, saved_cursor);
        ui.focus_window(other).unwrap();
        ui.last_area = Rect::new(0, 0, width, height);
        let before = ui.desktop.arrange(ui.last_area);
        let active = ui.desktop.active_tab();
        let area = before.iter().find(|p| p.window == window).unwrap().area;
        let labels = buffer_tabs::layout(
            &ui.desktop, ui.desktop.window(window).unwrap(), area,
        );
        let label = labels.iter().find(|label| label.index == 1).unwrap();
        // 从另一焦点窗口点击标签；正文选区路径应继续将此点击交给Ui。
        click(&mut ui, label.area.x, label.area.y);
        let view = ui.desktop.window(window).unwrap();
        prop_assert_eq!(ui.desktop.focused(), Some(window));
        prop_assert_eq!(view.buffer, ids[1]);
        prop_assert_eq!(view.viewport.scroll, scroll);
        prop_assert_eq!(&view.output_selection, &selected);
        prop_assert_eq!(view.reading_anchor.as_ref(), Some(&anchor));
        prop_assert_eq!(view.buffer_tabs.as_ref(), Some(&ids));
        let fields = |placements: Vec<Placement>| placements.into_iter()
            .map(|p| (p.window, p.area, p.floating)).collect::<Vec<_>>();
        prop_assert_eq!(fields(ui.desktop.arrange(ui.last_area)),
            fields(before));
        prop_assert_eq!(ui.desktop.active_tab(), active);
        action(&mut ui, "ui.buffer.next").unwrap();
        prop_assert_eq!(ui.desktop.window(window).unwrap().buffer, ids[2]);
        action(&mut ui, "ui.buffer.previous").unwrap();
        prop_assert_eq!(ui.desktop.window(window).unwrap().viewport.scroll,
            scroll);
        select(&mut ui, 1).unwrap();
        prop_assert_eq!(&ui.pane().editor.text, "草稿abc");
        prop_assert_eq!(ui.pane().editor.cursor, saved_cursor);
    }

    #[test]
    fn palette_tab_bar_toggle_preserves_references_and_keyboard_navigation(
        width in 80u16..180, height in 20u16..50,
    ) {
        let (mut ui, window, other, _) = fixture();
        let mut content = AppBuffer::view(BufferKind::Palette, None);
        content.query = "保留查询".into();
        let palette = ui.desktop.create_buffer("隐藏标签", content);
        ui.bind_window(window, palette).unwrap();
        ui.focus_window(other).unwrap();
        ui.last_area = Rect::new(0, 0, width, height);
        let area = ui.desktop.arrange(ui.last_area).into_iter()
            .find(|p| p.window == window).unwrap().area;
        let view = ui.desktop.window(window).unwrap();
        prop_assert!(buffer_tabs::visible(view));
        let labels = buffer_tabs::layout(&ui.desktop, view, area);
        let label = labels.iter().find(|label| label.index == 1).unwrap();
        let point = (label.area.x, label.area.y);
        let references = view.buffer_tabs.clone();
        let options = WindowOptions {
            tab_bar: false, ..view.options
        };
        ui.desktop.set_window_options(window, options).unwrap();
        let view = ui.desktop.window(window).unwrap();
        prop_assert!(!buffer_tabs::visible(view));
        prop_assert!(buffer_tabs::layout(&ui.desktop, view, area).is_empty());
        prop_assert!(buffer_tabs::row(view, area).is_empty());
        prop_assert_eq!(view.content_rect(area), options.content_rect(area));
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| crate::render::render(frame, &ui)).unwrap();
        let screen = terminal.backend().buffer();
        let glyphs = (area.x..area.right()).map(|x| {
            screen[(x, point.1)].symbol()
        }).collect::<String>();
        prop_assert!(!glyphs.contains("隐藏标签"));
        click(&mut ui, point.0, point.1);
        let view = ui.desktop.window(window).unwrap();
        prop_assert_eq!(ui.desktop.focused(), Some(window));
        prop_assert_eq!(view.buffer, palette);
        prop_assert_eq!(&view.buffer_tabs, &references);
        prop_assert_eq!(&ui.desktop.buffer(palette).unwrap().content.query,
            "保留查询");
        crate::key_action(&mut ui, crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Right, KeyModifiers::ALT,
        )).unwrap();
        prop_assert_eq!(ui.desktop.window(window).unwrap().buffer,
            references.as_ref().unwrap()[0]);
        crate::key_action(&mut ui, crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Left, KeyModifiers::ALT,
        )).unwrap();
        prop_assert_eq!(ui.desktop.window(window).unwrap().buffer, palette);
        ui.desktop.set_window_options(window, WindowOptions {
            tab_bar: true, ..options
        }).unwrap();
        terminal.draw(|frame| crate::render::render(frame, &ui)).unwrap();
        let labels = buffer_tabs::layout(
            &ui.desktop, ui.desktop.window(window).unwrap(), area,
        );
        let first = &labels[0];
        prop_assert_eq!(first.area.y, area.y);
        let theme = crate::render::theme(&ui);
        let screen = terminal.backend().buffer();
        prop_assert_eq!(Some(screen[(area.right() - 1, area.y)].bg),
            theme.style("buffer_tab.inactive").bg);
        prop_assert_eq!(terminal.backend().buffer()[
            (first.area.x, first.area.y)
        ].symbol(), " ");
        prop_assert_eq!(&ui.desktop.window(window).unwrap().buffer_tabs,
            &references);
    }

    #[test]
    fn sidebar_title_and_blank_focus_keep_search(
        query in "[a-z]{1,12}", width in 100u16..180,
        height in 24u16..60,
    ) {
        let mut ui = Ui::new(Default::default());
        ui.sidebar.query = query.clone();
        ui.sidebar.searching = true;
        ui.sidebar_refresh();
        let area = Rect::new(0, 0, width, height);
        crate::render::prepare(&mut ui, area);
        let rail = ui.desktop.windows().find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Agents
        }).unwrap().id;
        let editor = ui.desktop.focused().unwrap();
        let placement = ui.desktop.arrange(area).into_iter()
            .find(|p| p.window == rail).unwrap().area;
        let selected = ui.sidebar.selected();
        for y in [placement.y, placement.bottom() - 1] {
            ui.focus_window(editor).unwrap();
            click(&mut ui, placement.x, y);
            prop_assert_eq!(ui.desktop.focused(), Some(rail));
            prop_assert_eq!(ui.sidebar.selected(), selected);
            prop_assert_eq!(&ui.sidebar.query, &query);
            prop_assert!(ui.sidebar.searching);
        }
    }

    #[test]
    fn modal_blocks_underlying_tabs_and_invalid_ordinal_is_atomic(
        width in 80u16..180, height in 20u16..50,
    ) {
        let (mut ui, window, _, ids) = fixture();
        ui.last_area = Rect::new(0, 0, width, height);
        let area = ui.desktop.arrange(ui.last_area).into_iter()
            .find(|p| p.window == window).unwrap().area;
        let labels = buffer_tabs::layout(
            &ui.desktop, ui.desktop.window(window).unwrap(), area,
        );
        let label = labels.iter().find(|label| label.index == 1).unwrap();
        let point = (label.area.x, label.area.y);
        let modal = ui.open_detail(BufferKind::Inbox, true).unwrap();
        let modal_buffer = ui.desktop.window(modal).unwrap().buffer;
        click(&mut ui, point.0, point.1);
        prop_assert_eq!(ui.desktop.focused(), Some(modal));
        prop_assert_eq!(ui.desktop.window(window).unwrap().buffer, ids[0]);
        prop_assert!(matches!(select(&mut ui, 9),
            Err(Error::InvalidTransition(_))));
        prop_assert_eq!(ui.desktop.window(modal).unwrap().buffer,
            modal_buffer);
        prop_assert_eq!(ui.desktop.window(window).unwrap().buffer_tabs
            .as_ref(), Some(&ids));
    }
}

#[test]
fn select_action_declares_index_parameter() {
    let descriptors = crate::actions::descriptors();
    let descriptor = descriptors
        .iter()
        .find(|item| item.id == "ui.buffer.select")
        .unwrap();
    assert_eq!(descriptor.scope, "global");
    let composition_compat::Shape::Record(fields) = &descriptor.parameters
    else {
        panic!("选择动作需要参数记录");
    };
    assert!(matches!(
        fields.get("index"),
        Some(composition_compat::Shape::Integer {
            signed: false,
            bits: 64
        })
    ));
    assert!(!descriptors.iter().any(|item| item.id == "ui.buffer.1"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn parameterized_selection_supports_large_ordinals(index in 10usize..40) {
        let (mut ui, window, _, _) = fixture();
        let ids: Vec<_> = (0..index).map(|i| {
            ui.desktop.create_buffer(format!("标签{i}"), AppBuffer::extension())
        }).collect();
        ui.bind_window(window, ids[0]).unwrap();
        ui.desktop.set_buffer_tabs(window, Some(ids.clone())).unwrap();
        select(&mut ui, index).unwrap();
        prop_assert_eq!(ui.desktop.window(window).unwrap().buffer, ids[index-1]);
        prop_assert_eq!(ui.desktop.window(window).unwrap().buffer_tabs.as_ref(),
            Some(&ids));
    }
}

#[test]
fn invalid_selection_parameters_preserve_window() {
    let (mut ui, window, _, ids) = fixture();
    for args in [
        serde_json::Value::Null,
        serde_json::json!({}),
        serde_json::json!({"index": 0}),
        serde_json::json!({"index": -1}),
        serde_json::json!({"index": 1.5}),
        serde_json::json!({"index": "2"}),
        serde_json::json!({"index": 1, "extra": true}),
    ] {
        assert!(matches!(
            crate::actions::execute(&mut ui, "ui.buffer.select", &args),
            Err(Error::InvalidArguments(_))
        ));
        assert_eq!(ui.desktop.window(window).unwrap().buffer, ids[0]);
    }
    assert!(matches!(
        select(&mut ui, usize::MAX),
        Err(Error::InvalidTransition(_))
    ));
    assert_eq!(ui.desktop.window(window).unwrap().buffer, ids[0]);
}

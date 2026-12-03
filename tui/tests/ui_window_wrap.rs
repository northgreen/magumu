//! 通过Ui公开入口验证共享Buffer的独立宽度、分隔线、缓存与真实Markdown。
use magumu_orchestration::{Agent, Message, Session, Snapshot};
use magumu_tui::{
    BufferKind, Ui,
    framework::{
        Axis, FloatPlacement, SplitSize, Tile, WindowId, WindowOptions,
    },
    prepare, render,
    scene::text::{Line, Span, Style},
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect};
use unicode_width::UnicodeWidthStr;

fn setup(source: &str, extension: bool) -> (Ui, WindowId) {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "wrap".into(),
            role: "reviewer".into(),
            model: "local".into(),
            workspace: ".".into(),
            session: 1,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    snapshot.sessions.insert(
        1,
        Session {
            recovery: Default::default(),
            id: 1,
            messages: vec![Message::text("assistant", source)],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
    let mut ui = Ui::new(snapshot);
    let buffer = ui
        .desktop
        .buffers()
        .find(|b| b.content.kind == BufferKind::Conversation)
        .unwrap()
        .id;
    if extension {
        let content = &mut ui.desktop.buffer_mut(buffer).unwrap().content;
        content.kind = BufferKind::Extension;
        // 分片恰好落在组合emoji内部，公开语义数据保持原串。
        content.lines = vec![Line::from(vec![
            Span::styled("a👩", Style::group("text.bold")),
            Span::raw(format!("‍💻{source}")),
        ])];
    }
    let tab = ui.desktop.create_tab("wrap");
    let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    ui.desktop.select_tab(tab).unwrap();
    ui.focus_window(window).unwrap();
    (ui, window)
}
fn area(ui: &Ui, window: WindowId, screen: Rect) -> Rect {
    let placement = ui
        .desktop
        .arrange(screen)
        .into_iter()
        .find(|p| p.window == window)
        .unwrap();
    ui.desktop
        .window(window)
        .unwrap()
        .content_rect(placement.area)
}
fn frame(ui: &mut Ui, screen: Rect) -> Buffer {
    prepare(ui, screen);
    let mut terminal =
        Terminal::new(TestBackend::new(screen.width, screen.height)).unwrap();
    terminal.draw(|f| render(f, ui)).unwrap();
    terminal.backend().buffer().clone()
}
fn assert_inside(cells: &Buffer, area: Rect) {
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let symbol = cells[(x, y)].symbol();
            assert!(
                usize::from(x) + symbol.width() <= usize::from(area.right()),
                "{symbol:?}越过{area:?}，位置({x},{y})"
            );
        }
    }
}
fn compact(cells: &Buffer, area: Rect) -> String {
    (area.y..area.bottom())
        .flat_map(|y| {
            (area.x..area.right()).map(move |x| cells[(x, y)].symbol())
        })
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

#[test]
fn single_window_narrow_widths_keep_the_complete_source() {
    let source = "a界Z👩‍💻é\u{301}".repeat(8);
    let (mut ui, window) = setup(&source, true);
    ui.desktop
        .set_window_options(
            window,
            WindowOptions {
                border: false,
                title: false,
                ..Default::default()
            },
        )
        .unwrap();
    // 应用小于48列时专门显示终端尺寸提示；极窄正文另由scene回归覆盖。
    for width in 48..66 {
        let screen = Rect::new(0, 0, width, 160);
        let cells = frame(&mut ui, screen);
        let inner = area(&ui, window, screen);
        assert_inside(&cells, inner);
        assert_eq!(compact(&cells, inner), format!("a👩‍💻{source}"));
    }
}

#[test]
fn shared_buffer_different_widths_resize_stream_scroll_and_borderless_separators()
 {
    let source = "a界Z👩‍💻é\u{301}🇨🇳".repeat(12);
    let (mut ui, first) = setup(&source, true);
    let second = ui.split_focused(Axis::Horizontal).unwrap();
    let tab = ui.desktop.active_tab().unwrap();
    ui.desktop
        .set_layout(
            tab,
            Tile::split(
                Axis::Horizontal,
                SplitSize::Percent(37),
                Tile::Window(first),
                Tile::Window(second),
            ),
        )
        .unwrap();
    let buffer = ui.desktop.window(first).unwrap().buffer;
    let expected = format!("a👩‍💻{source}");
    for border in [false, true] {
        for id in [first, second] {
            ui.desktop
                .set_window_options(
                    id,
                    WindowOptions {
                        border,
                        title: border,
                        separator: true,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        for width in [57, 58, 61, 80, 57] {
            let screen = Rect::new(0, 0, width, 100);
            let cells = frame(&mut ui, screen);
            let a = area(&ui, first, screen);
            let b = area(&ui, second, screen);
            assert_ne!(a.width, b.width);
            for rect in [a, b] {
                assert_inside(&cells, rect);
                assert_eq!(compact(&cells, rect), expected);
            }
            // 缩放后Prepare尚未完成时仍需保证旧帧在新正文内。
            let smaller = Rect::new(0, 0, width - 1, 100);
            let mut terminal =
                Terminal::new(TestBackend::new(width - 1, 100)).unwrap();
            terminal.draw(|f| render(f, &ui)).unwrap();
            for id in [first, second] {
                assert_inside(
                    terminal.backend().buffer(),
                    area(&ui, id, smaller),
                );
            }
            // 仅改变正文revision，第二个窗口的宽度分区须保留独立身份。
            ui.desktop
                .update_buffer(buffer, |content| {
                    content.lines[0].spans.push(Span::raw("尾"));
                })
                .unwrap();
            let cells = frame(&mut ui, screen);
            for id in [first, second] {
                assert_inside(&cells, area(&ui, id, screen));
            }
            ui.desktop
                .update_buffer(buffer, |content| {
                    content.lines[0].spans.pop();
                })
                .unwrap();
        }
    }
    assert_eq!(ui.desktop.window(second).unwrap().buffer, buffer);
}

#[test]
fn markdown_inline_code_tables_and_user_cards_fit_each_window() {
    let source = concat!(
        "ANCHOR_BEGIN\n\n",
        "agent/src 以 **Coordinator 单写者** 为核心：\n\n",
        "- `coordinator.rs` 持业务状态；`dispatch.rs` 处理命令；",
        "model/ model.rs ChatCompletions Responses 双传输统一事件 中文👩‍💻\n",
        "- **a界Z界Z界Z界Z界Z界Z界Z界Z**\n\n",
        "```rust\nlet identifier_without_breaks_abcdefghijklmnopqrstuvwxyz = ",
        "\"中文👩‍💻\";\n\tlet second = 42;\n```\n\n",
        "| 字段 | 值 |\n| --- | --- |\n",
        "| 表格锚点 | a界Z界Z👩‍💻abcdefghijklmnopqrstuvwxyz |\n\n",
        "ANCHOR_END"
    );
    let (mut ui, first) = setup(source, false);
    ui.snapshot.sessions.get_mut(&1).unwrap().messages.insert(
        0,
        Message::text("user", "CARD_ANCHOR a界Z👩‍💻abcdefghijklmnopqrstuvwxyz"),
    );
    let second = ui.split_focused(Axis::Horizontal).unwrap();
    for width in [57, 58, 79, 100] {
        let screen = Rect::new(0, 0, width, 140);
        let cells = frame(&mut ui, screen);
        for id in [first, second] {
            let inner = area(&ui, id, screen);
            assert_inside(&cells, inner);
            let text = compact(&cells, inner);
            for marker in [
                "ANCHOR_BEGIN",
                "ANCHOR_END",
                "表格锚点",
                "CARD_ANCHOR",
                "identifier_without_breaks_abcdefghijklmnopqrstuvwxyz",
            ] {
                assert!(text.contains(marker), "缺少{marker}：{text}");
            }
        }
    }
    assert_eq!(ui.snapshot.sessions[&1].messages[1].content, source);
}

#[test]
fn floating_shared_content_and_horizontal_scroll_clip_whole_graphemes() {
    let source = "a界Z👩‍💻".repeat(40);
    let (mut ui, first) = setup(&source, true);
    let buffer = ui.desktop.window(first).unwrap().buffer;
    let tab = ui.desktop.active_tab().unwrap();
    let floating = ui
        .desktop
        .open_float(tab, buffer, FloatPlacement::default(), true)
        .unwrap();
    for (width, height) in [(60, 24), (61, 25), (80, 30)] {
        let screen = Rect::new(0, 0, width, height);
        for horizontal in [0, 1, 2, 3] {
            let view = ui.desktop.viewport_mut(floating).unwrap();
            view.horizontal = horizontal;
            view.follow = false;
            view.scroll = 1;
            let cells = frame(&mut ui, screen);
            assert_inside(&cells, area(&ui, floating, screen));
        }
    }
    assert_eq!(ui.desktop.window(floating).unwrap().buffer, buffer);
}

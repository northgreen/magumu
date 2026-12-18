//! 完整绘制比较准备前后的字符、前景和背景。
use super::tests::snapshot;
use super::*;
use magumu_session_api::{ExecutionSubject, Run, RunState};
use proptest::prelude::*;
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect};

fn draw(ui: &Ui, rect: Rect) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(160, 60)).unwrap();
    terminal
        .draw(|frame| crate::render::render(frame, ui))
        .unwrap();
    let screen = terminal.backend().buffer();
    let mut result = Buffer::empty(rect);
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            result[(x, y)] = screen[(x, y)].clone();
        }
    }
    result
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn streaming_sidebar_frames_stay_stable(
        id in 1u64..100_000, name in "[a-z]{1,10}",
        chunks in prop::collection::vec("[a-z]{1,20}", 1..8),
        focused in any::<bool>(),
    ) {
        let mut snapshot = snapshot(id, &name);
        snapshot.agents.get_mut(&id).unwrap().current = Some(id);
        snapshot.runs.insert(id, Run {
            id, agent: id, task: id, subject: ExecutionSubject::Task(id),
            lease: 1, state: RunState::Generating, prompt: String::new(),
            tools: vec![], text: String::new(), error: None, steps: 0,
            input_tokens: 0, output_tokens: 0, requests: vec![],
        });
        let mut ui = Ui::new(snapshot.clone());
        let original_focus = ui.desktop.focused().unwrap();
        let area = Rect::new(0, 0, 160, 60);
        let window = ui.desktop.windows().find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Agents
        }).unwrap().id;
        if focused { ui.focus_window(window).unwrap(); }
        crate::render::prepare(&mut ui, area);
        let place = ui.desktop.arrange(area).into_iter()
            .find(|p| p.window == window).unwrap();
        let view = ui.desktop.window(window).unwrap();
        let rect = view.content_rect(place.area);
        let buffer = view.buffer;
        let revision = ui.desktop.buffer(buffer).unwrap().revision;
        let generation = ui.sidebar_generation();
        let expected = draw(&ui, rect);
        for chunk in chunks {
            snapshot.sequence += 1;
            snapshot.runs.get_mut(&id).unwrap().text.push_str(&chunk);
            ui.update(snapshot.clone());
            // 权威更新后、Prepare开始前，旧成功帧应完整保留。
            prop_assert_eq!(draw(&ui, rect), expected.clone());
            prop_assert_eq!(ui.sidebar_generation(), generation);
            // 强制走旧layout paint分支，核对其配色与成功帧一致。
            ui.document_frames.remove(&window);
            prop_assert_eq!(draw(&ui, rect), expected.clone());
            crate::render::prepare(&mut ui, area);
            prop_assert_eq!(draw(&ui, rect), expected.clone());
            prop_assert_eq!(ui.desktop.buffer(buffer).unwrap().revision,
                revision);
        }
        let theme = crate::render::theme(&ui);
        let selected_bg = theme.style("sidebar.selected").bg.unwrap();
        let surface_bg = theme.style("ui.surface").bg.unwrap();
        prop_assert_ne!(selected_bg, surface_bg);
        for (state, current, label, highlight) in [
            (RunState::AwaitingInput, Some(id), "WAIT", "diagnostic.info"),
            (RunState::ExecutingTools, Some(id), "RUN", "diagnostic.warning"),
            (RunState::Completed, None, "IDLE", "diagnostic.success"),
            (RunState::Failed, None, "FAILED", "diagnostic.error"),
        ] {
            let previous = ui.sidebar_generation();
            snapshot.agents.get_mut(&id).unwrap().current = current;
            snapshot.runs.get_mut(&id).unwrap().state = state;
            snapshot.sequence += 1;
            ui.update(snapshot.clone());
            prop_assert_ne!(ui.sidebar_generation(), previous);
            crate::render::prepare(&mut ui, area);
            let items = &ui.desktop.buffer(buffer).unwrap().content.items;
            prop_assert!(items[0].text.contains(label));
            let rendered = draw(&ui, rect);
            for y in [rect.y + 1, rect.y + 2] {
                let marker = &rendered[(rect.x, y)];
                let tail = &rendered[(rect.right() - 1, y)];
                prop_assert_eq!(marker.symbol(), "│");
                prop_assert_eq!(marker.fg, theme.style(highlight).fg.unwrap());
                prop_assert_eq!(marker.bg, selected_bg);
                prop_assert_eq!(tail.bg, selected_bg);
            }
            prop_assert_eq!(rendered[(rect.x, rect.y + 3)].bg, surface_bg);
        }
        // 焦点变化立即走旧layout绘制，与下一次成功帧逐格一致。
        let next_focus = if focused { original_focus } else { window };
        ui.focus_window(next_focus).unwrap();
        let focus_frame = draw(&ui, rect);
        crate::render::prepare(&mut ui, area);
        prop_assert_eq!(draw(&ui, rect), focus_frame);
        let previous = ui.sidebar_generation();
        ui.sidebar_cycle();
        prop_assert_ne!(ui.sidebar_generation(), previous);
        let previous = ui.sidebar_generation();
        ui.sidebar.query = name;
        ui.sidebar.searching = true;
        ui.sidebar_refresh();
        prop_assert_ne!(ui.sidebar_generation(), previous);
    }
    #[test]
    fn sidebar_semantic_fields_invalidate(
        id in 1u64..100_000, name in "[a-z]{1,10}",
    ) {
        let mut ui = Ui::new(snapshot(id, &name));
        let mut previous = ui.sidebar_generation();
        for field in 0..7 {
            match field {
                0 => ui.snapshot.agents.get_mut(&id).unwrap().name.push('x'),
                1 => ui.snapshot.agents.get_mut(&id).unwrap().role.push('x'),
                2 => ui.snapshot.agents.get_mut(&id).unwrap().enabled = false,
                3 => ui.snapshot.collaboration.groups[0].name.push('x'),
                4 => ui.sidebar.select(Target::Group(id)),
                5 => ui.locale_revision += 1,
                _ => { ui.snapshot.agents.remove(&id); },
            }
            let current = ui.sidebar_generation();
            prop_assert_ne!(current, previous);
            previous = current;
        }
    }
}

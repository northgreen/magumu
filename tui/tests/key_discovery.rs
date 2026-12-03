use magumu_orchestration::Snapshot;
use magumu_tui::keymap::{
    BindingStatus, Config, Context, InputState, Keymaps, Resolution, parse_key,
};
use magumu_tui::{Ui, key_action, prepare};
use ratatui::layout::Rect;

fn context() -> Context {
    Context {
        editable: true,
        has_agent: false,
        window: 1,
        buffer: 1,
        tab: 1,
        key: "editor".into(),
        mode: "edit".into(),
        transient: None,
        modal: false,
    }
}
fn maps() -> Keymaps {
    Keymaps::compile(
        serde_json::from_value(serde_json::json!({
            "global": [
                {"keys":["Ctrl+x","文","a"],"consume":true,"hint":"分支甲"},
                {"keys":["Ctrl+x","文","b"],"consume":true,"hint":"分支乙"},
                {"keys":["Ctrl+x","c"],"consume":true,"when":{"editable":false}},
                {"keys":["z"],"consume":true}
            ],
            "modes":{"edit":{"bindings":[{"keys":["z"],"consume":true}]}}
        }))
        .unwrap(),
    )
    .unwrap()
}
#[test]
fn next_keys_are_compiled_edges_with_filtered_group_counts() {
    let maps = maps();
    let mut state = InputState::default();
    maps.resolve(&mut state, context(), parse_key("Ctrl+x").unwrap());
    let rows = maps.continuations(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].key.as_str(), rows[0].available, rows[0].group),
        ("文", 2, true)
    );
    maps.resolve(&mut state, context(), parse_key("文").unwrap());
    assert_eq!(maps.continuations(&state).len(), 2);
    assert_eq!(
        maps.resolve(&mut state, context(), parse_key("Backspace").unwrap()),
        Resolution::Consumed
    );
    assert_eq!(state.pending, ["Ctrl+x"]);
    maps.resolve(&mut state, context(), parse_key("Backspace").unwrap());
    assert!(maps.continuations(&state).is_empty());
    assert!(state.hint_started().is_none());
    assert!(!maps.expiry_timer_active(&state));
}
#[test]
fn directory_reports_shadowing_and_context_changes_clear_prefix() {
    let maps = maps();
    let mut state = InputState::default();
    maps.reconcile(&mut state, context());
    let entries = maps.binding_entries(&state);
    assert!(entries.iter().any(|r| r.layer == "global"
        && r.binding.keys == ["z"]
        && matches!(r.status, BindingStatus::Shadowed(_))));
    assert!(
        entries.iter().any(
            |r| r.layer == "mode:edit" && r.status == BindingStatus::Active
        )
    );
    maps.resolve(&mut state, context(), parse_key("Ctrl+x").unwrap());
    maps.reconcile(
        &mut state,
        Context {
            window: 2,
            ..context()
        },
    );
    assert!(state.pending.is_empty());
    assert!(state.hint_started().is_none());
    maps.resolve(&mut state, context(), parse_key("Ctrl+x").unwrap());
    maps.reconcile(
        &mut state,
        Context {
            transient: Some("candidates".into()),
            ..context()
        },
    );
    assert!(state.pending.is_empty());
}
#[test]
fn settings_validate_at_runtime_and_default_to_four_hundred_ms() {
    let settings = magumu_tui::keymap::WhichKeySettings::default();
    assert!(settings.enabled);
    assert_eq!(settings.delay_ms, 400);
    for value in [
        serde_json::json!({"which_key":{"width":15}}),
        serde_json::json!({"which_key":{"height":4}}),
        serde_json::json!({"which_key":{"delay_ms":60001}}),
        serde_json::json!({"which_key":{"delay_ms":-1}}),
        serde_json::json!({"which_key":{"delay_ms":1.5}}),
        serde_json::json!({"which_key":{"unknown":true}}),
    ] {
        assert!(
            serde_json::from_value::<Config>(value)
                .map_err(|e| e.to_string())
                .and_then(|c| Keymaps::compile(c).map_err(|e| e.to_string()))
                .is_err()
        );
    }
}
#[test]
fn hint_is_bottom_right_without_modal_or_focus_and_toggle_preserves_binding() {
    let mut ui = Ui::new(Snapshot::default());
    ui.configure_keymap(
        serde_json::from_value(serde_json::json!({
            "which_key":{"delay_ms":0,"width":40,"height":8}
        }))
        .unwrap(),
    )
    .unwrap();
    let focused = ui.desktop.focused();
    key_action(&mut ui, parse_key("Ctrl+w").unwrap()).unwrap();
    prepare(&mut ui, Rect::new(0, 0, 100, 30));
    assert_eq!(ui.desktop.focused(), focused);
    assert_eq!(ui.desktop.modal(), None);
    let window = ui
        .desktop
        .windows()
        .find(|w| ui.desktop.buffer(w.buffer).unwrap().title == "下一键")
        .unwrap();
    assert!(!window.focusable);
    assert_eq!(
        window.options.backdrop,
        magumu_tui::framework::Backdrop::None
    );
    let placement = ui
        .desktop
        .arrange(Rect::new(0, 0, 100, 30))
        .into_iter()
        .find(|p| p.window == window.id)
        .unwrap();
    assert_eq!((placement.area.right(), placement.area.bottom()), (100, 30));
    key_action(&mut ui, parse_key("Esc").unwrap()).unwrap();
    prepare(&mut ui, Rect::new(0, 0, 100, 30));
    assert!(
        ui.desktop.windows().all(|w| ui
            .desktop
            .buffer(w.buffer)
            .unwrap()
            .title
            != "下一键")
    );
    ui.command("/which-key off".into()).unwrap();
    key_action(&mut ui, parse_key("Ctrl+w").unwrap()).unwrap();
    prepare(&mut ui, Rect::new(0, 0, 100, 30));
    assert!(
        ui.desktop.windows().all(|w| ui
            .desktop
            .buffer(w.buffer)
            .unwrap()
            .title
            != "下一键")
    );
    let count = ui.desktop.windows().count();
    key_action(&mut ui, parse_key("v").unwrap()).unwrap();
    assert_eq!(ui.desktop.windows().count(), count + 1);
}
#[test]
fn browser_search_details_and_resize_keep_selected_binding() {
    let mut ui = Ui::new(Snapshot::default());
    ui.command("/keymap".into()).unwrap();
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    key_action(&mut ui, parse_key("Down").unwrap()).unwrap();
    let selected = ui.desktop.window(window).unwrap().viewport.selection;
    assert_eq!(selected, 1);
    prepare(&mut ui, Rect::new(0, 0, 40, 20));
    assert_eq!(
        ui.desktop.window(window).unwrap().viewport.selection,
        selected
    );
    for c in "ui.quit".chars() {
        key_action(&mut ui, parse_key(&c.to_string()).unwrap()).unwrap();
    }
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    key_action(&mut ui, parse_key("Down").unwrap()).unwrap();
    assert_eq!(ui.desktop.window(window).unwrap().viewport.selection, 0);
    key_action(&mut ui, parse_key("Enter").unwrap()).unwrap();
    assert!(
        ui.desktop
            .buffer(buffer)
            .unwrap()
            .content
            .lines
            .iter()
            .flat_map(|l| &l.spans)
            .any(|s| s.content.contains("action:"))
    );
    key_action(&mut ui, parse_key("Esc").unwrap()).unwrap();
    assert_eq!(ui.desktop.focused(), Some(window));
    key_action(&mut ui, parse_key("Esc").unwrap()).unwrap();
    assert_ne!(ui.desktop.focused(), Some(window));
    ui.command("/keymap export".into()).unwrap();
    assert!(!ui.quitting);
}

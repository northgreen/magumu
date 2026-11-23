use next_agent::*;
use next_tui::{
    Bindings, Ui, key_action,
    keymap::{Config, Context, InputState, Keymaps, Resolution, Target, parse_key},
    prepare,
};
use ratatui::layout::Rect;
fn context() -> Context {
    Context {
        editable: true,
        has_agent: true,
        window: 1,
        buffer: 1,
        tab: 1,
        key: "test".into(),
        mode: "edit".into(),
        transient: None,
        modal: false,
    }
}
#[test]
fn typed_conditions_filter_bindings_before_capturing_prefixes() {
    let config = serde_json::from_str(
        r#"{
        "version": 1,
        "global": [{"keys": ["z"], "action": "global"}],
        "modes": {
            "edit": {
                "bindings": [{
                    "keys": ["z"], "action": "local",
                    "when": {"editable": false}
                }]
            }
        }
    }"#,
    )
    .unwrap();
    let maps = Keymaps::compile(config).unwrap();
    let mut state = InputState::default();
    assert!(matches!(
        maps.resolve(&mut state, context(), parse_key("z").unwrap()),
        Resolution::Target(Target::Action(id, _)) if id == "global"
    ));
    assert!(matches!(
        maps.resolve(
            &mut state,
            Context { editable: false, ..context() },
            parse_key("z").unwrap(),
        ),
        Resolution::Target(Target::Action(id, _)) if id == "local"
    ));
    assert!(
        Bindings::parse(
            r#"{"version":1,"global":[{"keys":["F10"],"action":"ui.quit","when":{"modal":false}}]}"#
        )
        .is_err()
    );
}
#[test]
fn strict_parser_rejects_unknown_fields_cycles_duplicate_sequences_and_prefix_ambiguity() {
    assert!(
        Bindings::parse(concat!(
            r#"{"version":1,"global":[{"keys":["F2"],"consume":true},"#,
            r#"{"keys":["F2"],"consume":true}]}"#,
        ))
        .is_err()
    );
    for input in [
        r#"{"version":2}"#,
        r#"{"version":1,"extra":true}"#,
        r#"{"version":1,"modes":{"a":{"extends":["b"]},"b":{"extends":["a"]}}}"#,
        r#"{"version":1,"global":[{"keys":["F25"],"consume":true}]}"#,
        r#"{"version":1,"global":[{"keys":["x"],"consume":true},{"keys":["x","y"],"consume":true}]}"#,
        r#"{"version":1,"global":[{"keys":["Ctrl+x"],"consume":true},{"keys":["Ctrl+x"],"consume":true}]}"#,
    ] {
        assert!(
            serde_json::from_str::<Config>(input)
                .map_err(|error| error.to_string())
                .and_then(|config| Keymaps::compile(config).map_err(|error| error.to_string()))
                .is_err(),
            "{input}"
        );
    }
}
#[test]
fn unbind_consume_reprocess_and_timeouts_have_explicit_results() {
    let config = serde_json::from_str(
        r#"{
        "version": 1,
        "prefix_timeout_ms": 5,
        "global": [
            {"keys": ["z"], "action": "global"},
            {"keys": ["Ctrl+x", "v"], "consume": true},
            {"keys": ["F2"], "hydra": "h"}
        ],
        "modes": {
            "edit": {"bindings": [
                {"keys": ["z"], "unbind": true},
                {"keys": ["x"], "consume": true}
            ]}
        },
        "hydras": {
            "h": {
                "title": "短暂", "scope": "desktop",
                "unknown": "exit_and_reprocess", "timeout_ms": 5,
                "heads": [{"keys": ["a"], "consume": true}]
            }
        }
    }"#,
    )
    .unwrap();
    let maps = Keymaps::compile(config).unwrap();
    let mut state = InputState::default();
    assert!(matches!(
        maps.resolve(&mut state, context(), parse_key("z").unwrap()),
        Resolution::Target(Target::Action(id, _)) if id == "global"
    ));
    assert_eq!(
        maps.resolve(&mut state, context(), parse_key("x").unwrap()),
        Resolution::Target(Target::Consume)
    );
    maps.resolve(&mut state, context(), parse_key("F2").unwrap());
    assert!(matches!(
        maps.resolve(&mut state, context(), parse_key("z").unwrap()),
        Resolution::Target(Target::Action(id, _)) if id == "global"
    ));
    maps.resolve(&mut state, context(), parse_key("Ctrl+x").unwrap());
    std::thread::sleep(std::time::Duration::from_millis(10));
    assert!(maps.expire(&mut state));
    assert!(state.pending.is_empty());
    maps.resolve(&mut state, context(), parse_key("F2").unwrap());
    std::thread::sleep(std::time::Duration::from_millis(10));
    assert!(maps.expire(&mut state));
    assert!(state.hydra.is_none());
}
#[test]
fn local_modes_hydra_and_prefixes_share_one_matcher() {
    let config = serde_json::from_str(
        r#"{
        "version": 1,
        "global": [
            {"keys": ["Ctrl+w", "v"], "action": "split"},
            {"keys": ["F2"], "hydra": "h"},
            {"keys": ["z"], "action": "global"}
        ],
        "modes": {
            "edit": {"bindings": [{"keys": ["z"], "action": "edit"}]},
            "browse": {"bindings": [{"keys": ["z"], "action": "browse"}]}
        },
        "buffers": [{"buffer": "test", "bindings": [
            {"keys": ["z"], "action": "local"},
            {"keys": ["F3"], "mode": "browse"}
        ]}],
        "hydras": {
            "h": {
                "title": "连续", "scope": "desktop",
                "heads": [
                    {"keys": ["w"], "action": "next", "after": "stay"},
                    {"keys": ["q"], "action": "quit", "after": "exit"}
                ]
            }
        }
    }"#,
    )
    .unwrap();
    let maps = Keymaps::compile(config).unwrap();
    let mut state = InputState::default();
    let ctx = context();
    let mut press = |key: &str| maps.resolve(&mut state, ctx.clone(), parse_key(key).unwrap());
    assert!(matches!(press("z"),Resolution::Target(Target::Action(id,_))if id=="local"));
    assert!(matches!(press("Ctrl+w"), Resolution::Pending(_)));
    assert!(matches!(press("v"),Resolution::Target(Target::Action(id,_))if id=="split"));
    assert!(matches!(press("F2"), Resolution::Target(Target::Hydra(_))));
    for _ in 0..3 {
        assert!(matches!(press("w"),Resolution::Target(Target::Action(id,_))if id=="next"));
    }
    assert_eq!(press("Esc"), Resolution::Consumed);
    assert_eq!(press("w"), Resolution::Unbound);
    press("F3");
    assert_eq!(maps.mode(&state, &ctx), "browse");
    assert_eq!(
        maps.mode(
            &state,
            &Context {
                window: 2,
                ..ctx.clone()
            }
        ),
        "edit"
    );
}
#[test]
fn focus_and_modal_changes_cancel_sequences_and_scoped_hydras() {
    let config = serde_json::from_str(
        r#"{
        "version": 1,
        "global": [
            {"keys": ["Ctrl+x", "v"], "consume": true},
            {"keys": ["F2"], "hydra": "h"}
        ],
        "hydras": {
            "h": {
                "title": "局部", "scope": "buffer_view",
                "heads": [{"keys": ["a"], "consume": true}]
            }
        }
    }"#,
    )
    .unwrap();
    let maps = Keymaps::compile(config).unwrap();
    let mut state = InputState::default();
    maps.resolve(&mut state, context(), parse_key("Ctrl+x").unwrap());
    assert_eq!(
        maps.resolve(
            &mut state,
            Context {
                window: 2,
                ..context()
            },
            parse_key("v").unwrap()
        ),
        Resolution::Unbound
    );
    maps.resolve(&mut state, context(), parse_key("F2").unwrap());
    assert!(state.hydra.is_some());
    maps.resolve(
        &mut state,
        Context {
            modal: true,
            ..context()
        },
        parse_key("a").unwrap(),
    );
    assert!(state.hydra.is_none());
}
#[test]
fn default_window_hydra_repeats_actions_and_escape_preserves_draft() {
    let mut ui = Ui::new(Snapshot::default());
    prepare(&mut ui, Rect::new(0, 0, 100, 30));
    let initial = ui.desktop.windows().count();
    for key in ["Ctrl+w", "Space", "v", "v", "Esc"] {
        key_action(&mut ui, parse_key(key).unwrap()).unwrap();
    }
    assert_eq!(ui.desktop.windows().count(), initial + 2);
    key_action(&mut ui, parse_key("i").unwrap()).unwrap();
    assert!(
        Bindings::parse(concat!(
            r#"{"version":1,"modes":{"edit":{"bindings":["#,
            r#"{"keys":["Ctrl+j"],"action":"edit.newline"}]}}}"#,
        ))
        .is_ok()
    );
}

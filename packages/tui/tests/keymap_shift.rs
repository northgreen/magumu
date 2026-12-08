//! legacy与增强键盘编码可重复携带Shift，可打印字符仍须解析为相同动作。
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_tui::keymap::{
    Config, Context, InputState, Keymaps, Resolution, Target, key_name,
    parse_key,
};

#[test]
fn uppercase_binding_accepts_shifted_terminal_events_without_losing_case() {
    let config: Config = serde_json::from_str(
        r#"{"global":[
            {"keys":["Y"],"action":"output.source"},
            {"keys":["y"],"action":"output.copy"}
        ]}"#,
    )
    .unwrap();
    let keymaps = Keymaps::compile(config).unwrap();
    for event in [
        KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT),
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::SHIFT),
    ] {
        let context = Context {
            editable: false,
            has_agent: true,
            window: 1,
            buffer: 1,
            tab: 1,
            key: "output".into(),
            mode: "browse".into(),
            transient: None,
            modal: false,
        };
        let result =
            keymaps.resolve(&mut InputState::default(), context, event);
        assert!(matches!(
            result, Resolution::Target(Target::Action(action, _))
                if action == "output.source"
        ));
    }
    assert_ne!(
        key_name(parse_key("y").unwrap()),
        key_name(parse_key("Y").unwrap())
    );
    assert_eq!(key_name(parse_key("Shift+y").unwrap()), "Y");
    assert_eq!(key_name(parse_key("Ctrl+Y").unwrap()), "Ctrl+Y");
    assert_eq!(key_name(parse_key("Shift+Tab").unwrap()), "Shift+Tab");
}

use next_tui::components::appearance::ThemeSettings;

#[test]
fn settings_reject_unknown_fields_modes_and_duplicate_palette_or_groups() {
    for input in [
        r#"{"unknown":true}"#,
        r#"{"theme":"mocha","theme":"latte"}"#,
        r#"{"color_mode":"rgb"}"#,
        r#"{"color_mode":256}"#,
        r#"{"color_mode":null}"#,
        r#"{"overrides":{"unknown":{}}}"#,
        r#"{"overrides":{"palette":{"red":"red","red":"blue"}}}"#,
        r#"{"overrides":{"groups":{"a":{"kind":"link","group":"b"},"a":{"kind":"link","group":"c"}}}}"#,
        r#"{"overrides":{"groups":{"a":{"kind":"link","group":"b","foreground":"red"}}}}"#,
    ] {
        assert!(
            serde_json::from_str::<ThemeSettings>(input).is_err(),
            "{input}"
        );
    }
    for mode in ["auto", "truecolor", "256", "16", "mono"] {
        let input = format!(r#"{{"theme":"mocha","color_mode":"{mode}"}}"#);
        let settings: ThemeSettings = serde_json::from_str(&input).unwrap();
        assert_eq!(serde_json::to_value(settings).unwrap()["color_mode"], mode);
    }
}

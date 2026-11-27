use magumu_tui::components::appearance::ThemeSettings;

#[test]
fn application_config_binds_all_theme_fields_and_diagram_groups() {
    let mut raw = serde_json::to_value(magumu_agent::Config::demo()).unwrap();
    raw["theme"] = serde_json::json!({
        "theme":"latte",
        "color_mode":"16",
        "overrides": {
            "palette":{"custom":"#123456"},
            "groups":{"diagram.text":{
                "kind":"style", "foreground":"custom", "background":"base",
                "add":["bold","italic","underline"], "remove":["dim","reverse","strike"]
            }}
        }
    });
    let config = magumu_agent::Config::parse(&raw.to_string()).unwrap();
    let settings = ThemeSettings::from(config.theme);
    assert_eq!(serde_json::to_value(&settings).unwrap(), raw["theme"]);
    let mut theme = magumu_tui::components::theme_provider::builtin_theme(&settings.theme).unwrap();
    theme.palette.extend(settings.overrides.palette);
    theme.groups.extend(settings.overrides.groups);
    let resolved = theme.compile(1).unwrap();
    for name in ["diagram.text", "diagram.source", "diagram.error"] {
        assert!(resolved.assigned(name), "{name}");
    }
    assert_eq!(
        resolved.style("diagram.text").fg,
        Some(ratatui::style::Color::Rgb(18, 52, 86))
    );
}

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

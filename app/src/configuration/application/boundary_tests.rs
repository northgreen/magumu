//! Independent inputs must agree across schemas and all application loaders.
use super::Config;
use crate::{
    configuration::Catalog,
    sources::{ConfigSelection, SourceErrorKind, UserDirectories, load_config},
};
use composition_config::{Definition, ParsedDocument};
use serde_json::{Value, json};

fn document(field: &str, value: Value) -> String {
    // These are independent input data, never serialized Config defaults.
    json!({
        "roles":[{"name":"reader","system_prompt":"Read only","tools":[]}],
        "providers":[],
        (field): value,
    })
    .to_string()
}

fn check_all(text: &str, accepted: bool) -> Option<(Config, Config)> {
    let parsed = ParsedDocument::parse(text).unwrap();
    let catalog = Catalog::builtin().unwrap().compile().unwrap();
    let schema = Definition::typed::<Config>("application")
        .unwrap()
        .compile()
        .unwrap();
    assert_eq!(catalog.validate(parsed.value()).is_ok(), accepted);
    assert_eq!(schema.validate(parsed.value()).is_ok(), accepted);
    assert_eq!(Config::parse(text).is_ok(), accepted);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.jsonc");
    std::fs::write(&path, text).unwrap();
    let direct = Config::load(&path);
    assert_eq!(direct.is_ok(), accepted);
    let selected = ConfigSelection {
        explicit: Some(path),
        environment: None,
        directories: UserDirectories {
            config: root.path().join("global"),
            state: root.path().join("state"),
            cache: root.path().join("cache"),
        },
        project: root.path().into(),
        project_trusted: false,
    };
    let layered = load_config(&selected);
    assert_eq!(layered.is_ok(), accepted);
    if !accepted {
        assert_eq!(layered.unwrap_err().kind, SourceErrorKind::InvalidConfig);
        return None;
    }
    let direct = direct.unwrap();
    let layered = layered.unwrap();
    assert_eq!(
        layered.document.get("$schema"),
        parsed.value().get("$schema")
    );
    Some((direct, layered.config))
}

#[test]
fn terminal_argv_schema_and_loaders_preserve_exact_owner_rules() {
    for (argv, accepted) in [
        (json!([]), true),
        (json!(["shell"]), true),
        (json!(["shell", "", " ", "\n"]), true),
        (json!([" shell ", "arg"]), true),
        (json!(["\u{200b}"]), true),
        (json!([""]), false),
        (json!([" \t\r\n"]), false),
        (json!(["\u{85}\u{a0}\u{1680}\u{2000}\u{3000}"]), false),
        (json!(["shell\0"]), false),
        (json!(["shell", "\0"]), false),
        (json!(["shell", "a\0b"]), false),
    ] {
        let text = document("terminal", json!({"argv":argv}));
        let owner: magumu_tui::embedded_terminal::Settings =
            serde_json::from_value(json!({"argv":argv})).unwrap();
        assert_eq!(owner.validate().is_ok(), accepted);
        if let Some((direct, layered)) = check_all(&text, accepted) {
            assert_eq!(json!(direct.terminal.argv), argv);
            assert_eq!(json!(layered.terminal.argv), argv);
        }
    }
    // Exercise every Unicode whitespace accepted by Rust's trim predicate.
    for whitespace in [
        '\u{9}', '\u{a}', '\u{b}', '\u{c}', '\u{d}', ' ', '\u{85}', '\u{a0}',
        '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}',
        '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
    ] {
        assert!(whitespace.is_whitespace());
        check_all(
            &document("terminal", json!({"argv":[whitespace.to_string()]})),
            false,
        );
    }
}

#[test]
fn schema_reference_counts_characters_and_preserves_association() {
    for reference in [
        "https://example.invalid/2026/schema.json".to_owned(),
        "界".repeat(4096),
        "🙂".repeat(4096),
        "a\u{2028}b".to_owned(),
    ] {
        let text = document("$schema", json!(reference));
        let (direct, layered) = check_all(&text, true).unwrap();
        for config in [direct, layered] {
            assert_eq!(config.schema_reference.as_deref(), Some(&*reference));
        }
    }
    for reference in
        [json!(null), json!(1), json!(""), json!("界".repeat(4097))]
    {
        check_all(&document("$schema", reference), false);
    }
    // C0, DEL and C1 controls include newline, NUL and NEL.
    for code in (0..=0x1f).chain(0x7f..=0x9f) {
        let control = char::from_u32(code).unwrap();
        assert!(control.is_control());
        let reference = format!("https://example.invalid/2026/{control}");
        check_all(&document("$schema", json!(reference)), false);
    }
}

#[test]
fn empty_localization_path_is_rejected_before_source_expansion() {
    let text = document(
        "localization",
        json!({"resources":[{
            "namespace":"ui", "language":"en-US", "path":""
        }]}),
    );
    check_all(&text, false);
    let text = document(
        "localization",
        json!({"resources":[{
            "namespace":"ui", "language":"en-US", "path":"locale.ftl"
        }]}),
    );
    let (direct, layered) = check_all(&text, true).unwrap();
    for config in [direct, layered] {
        let path = &config.localization.resources[0].path;
        assert!(path.is_absolute());
        assert!(path.ends_with("locale.ftl"));
    }
}

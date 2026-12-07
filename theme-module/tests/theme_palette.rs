//! 逐项锁定官方26色与paint降级，避免只验一个强调色就误称完整色表
use magumu_theme_module::theme as builtin_theme;
use magumu_tui::scene::highlight::{ColorMode, TerminalColors};
use ratatui::style::{Color, Modifier};

const TOKENS: &str = concat!(
    "rosewater flamingo pink mauve red maroon peach yellow green teal ",
    "sky sapphire blue lavender text subtext1 subtext0 overlay2 overlay1 ",
    "overlay0 surface2 surface1 surface0 base mantle crust",
);

#[test]
fn all_four_official_flavors_have_exactly_the_26_pinned_colors() {
    for (name, values) in [
        (
            "latte",
            concat!(
                "dc8a78 dd7878 ea76cb 8839ef d20f39 e64553 fe640b df8e1d ",
                "40a02b 179299 04a5e5 209fb5 1e66f5 7287fd 4c4f69 5c5f77 ",
                "6c6f85 7c7f93 8c8fa1 9ca0b0 acb0be bcc0cc ccd0da eff1f5 ",
                "e6e9ef dce0e8",
            ),
        ),
        (
            "frappe",
            concat!(
                "f2d5cf eebebe f4b8e4 ca9ee6 e78284 ea999c ef9f76 e5c890 ",
                "a6d189 81c8be 99d1db 85c1dc 8caaee babbf1 c6d0f5 b5bfe2 ",
                "a5adce 949cbb 838ba7 737994 626880 51576d 414559 303446 ",
                "292c3c 232634",
            ),
        ),
        (
            "macchiato",
            concat!(
                "f4dbd6 f0c6c6 f5bde6 c6a0f6 ed8796 ee99a0 f5a97f eed49f ",
                "a6da95 8bd5ca 91d7e3 7dc4e4 8aadf4 b7bdf8 cad3f5 b8c0e0 ",
                "a5adcb 939ab7 8087a2 6e738d 5b6078 494d64 363a4f 24273a ",
                "1e2030 181926",
            ),
        ),
        (
            "mocha",
            concat!(
                "f5e0dc f2cdcd f5c2e7 cba6f7 f38ba8 eba0ac fab387 f9e2af ",
                "a6e3a1 94e2d5 89dceb 74c7ec 89b4fa b4befe cdd6f4 bac2de ",
                "a6adc8 9399b2 7f849c 6c7086 585b70 45475a 313244 1e1e2e ",
                "181825 11111b",
            ),
        ),
    ] {
        let theme = builtin_theme(name).unwrap();
        assert_eq!(theme.palette.len(), 26, "{name}");
        for (token, hex) in
            TOKENS.split_whitespace().zip(values.split_whitespace())
        {
            assert_eq!(
                theme.palette[token],
                format!("#{hex}"),
                "{name}.{token}"
            );
        }
        let resolved = theme.compile(1).unwrap();
        for group in [
            "ui.border.focused",
            "ui.border.unfocused",
            "ui.selected.focused",
            "ui.selected.unfocused",
            "diagnostic.error",
            "diagnostic.warning",
            "diagnostic.info",
            "diagnostic.success",
            "diff.add",
            "diff.delete",
            "diff.header",
            "diff.context",
            "markdown.heading",
            "markdown.link",
            "markdown.code",
            "syntax.keyword",
            "syntax.string",
            "syntax.comment",
            "tool.title",
            "tool.surface",
            "tool.error",
            "tool.running",
            "diagram.text",
            "diagram.border",
            "diagram.edge",
            "diagram.label",
            "diagram.surface",
            "diagram.error",
        ] {
            assert!(resolved.assigned(group), "{name}.{group}");
        }
    }
    builtin_theme("legacy").unwrap().compile(1).unwrap();
    assert!(builtin_theme("missing").is_err());
}

#[test]
fn explicit_color_modes_override_detection_and_preserve_noncolor_cues() {
    let terminal = TerminalColors {
        no_color: true,
        term: "xterm-256color".into(),
        color_term: "truecolor".into(),
    };
    assert_eq!(terminal.resolve(ColorMode::Auto), ColorMode::Mono);
    assert_eq!(terminal.resolve(ColorMode::Truecolor), ColorMode::Truecolor);
    let base = builtin_theme("mocha").unwrap().compile(7).unwrap();
    for mode in [
        ColorMode::Truecolor,
        ColorMode::Ansi256,
        ColorMode::Ansi16,
        ColorMode::Mono,
    ] {
        let theme = base.clone().with_color_mode(mode, &terminal);
        assert_eq!(theme.revision, 7);
        let color = theme.style("syntax.keyword").fg;
        match mode {
            ColorMode::Truecolor => {
                assert_eq!(color, Some(Color::Rgb(203, 166, 247)))
            }
            ColorMode::Ansi256 => {
                assert!(matches!(color, Some(Color::Indexed(_))))
            }
            ColorMode::Ansi16 => {
                assert!(!matches!(
                    color,
                    Some(Color::Rgb(..) | Color::Indexed(_))
                ))
            }
            ColorMode::Mono => {
                assert_eq!(color, None);
                assert_eq!(theme.style("ui.surface").bg, None);
                assert!(
                    theme
                        .style("diagnostic.error")
                        .add_modifier
                        .contains(Modifier::UNDERLINED)
                );
                assert!(
                    theme
                        .style("ui.selected")
                        .add_modifier
                        .contains(Modifier::REVERSED)
                );
            }
            ColorMode::Auto => unreachable!(),
        }
    }
    let focused = base.with_focus(true).style("ui.selected");
    let unfocused = base.with_focus(false).style("ui.selected");
    assert_ne!(focused.bg, unfocused.bg);
}

#[test]
fn auto_uses_only_explicit_terminal_capabilities_not_guessed_background() {
    for (no_color, color_term, term, expected) in [
        (false, "truecolor", "xterm", ColorMode::Truecolor),
        (false, "24bit", "xterm", ColorMode::Truecolor),
        (false, "", "xterm-256color", ColorMode::Ansi256),
        (false, "", "xterm", ColorMode::Ansi16),
        (false, "", "dumb", ColorMode::Mono),
        (true, "truecolor", "xterm", ColorMode::Mono),
    ] {
        let terminal = TerminalColors {
            no_color,
            color_term: color_term.into(),
            term: term.into(),
        };
        assert_eq!(terminal.resolve(ColorMode::Auto), expected);
    }
}

#[test]
fn native_legacy_adapter_maps_purpose_not_a_color_named_group() {
    use magumu_tui::components::theme_provider::host_legacy_style;
    assert_eq!(
        host_legacy_style(Color::Red, false)
            .unwrap()
            .groups
            .as_ref(),
        &vec!["diagnostic.error".to_string()]
    );
    assert_eq!(
        host_legacy_style(Color::Blue, true)
            .unwrap()
            .groups
            .as_ref(),
        &vec!["tool.surface".to_string()]
    );
    assert!(host_legacy_style(Color::Rgb(1, 2, 3), false).is_err());
    assert!(host_legacy_style(Color::Indexed(1), false).is_err());
}

#[test]
fn visual_state_overrides_only_its_explicit_channels_after_base_assignment() {
    use magumu_tui::scene::highlight::{Assignment, Effect};
    let mut theme = builtin_theme("mocha").unwrap();
    theme.groups.insert(
        "ui.selected".into(),
        Assignment::Style {
            foreground: Some("red".into()),
            background: None,
            add: vec![Effect::Underline],
            remove: vec![],
        },
    );
    theme.groups.insert(
        "ui.selected.focused".into(),
        Assignment::Style {
            foreground: None,
            background: Some("base".into()),
            add: vec![],
            remove: vec![],
        },
    );
    let style = theme
        .compile(1)
        .unwrap()
        .with_focus(true)
        .style("ui.selected");
    assert_eq!(style.fg, Some(Color::Rgb(243, 139, 168)));
    assert_eq!(style.bg, Some(Color::Rgb(30, 30, 46)));
    assert!(style.add_modifier.contains(Modifier::UNDERLINED));
}

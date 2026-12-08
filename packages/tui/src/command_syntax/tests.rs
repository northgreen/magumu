//! 语法与UTF-8编辑的不变量回归，不访问真实用户目录
use super::*;
fn syntax() -> CommandSyntax {
    CommandSyntax::sequence(vec![
        ArgumentSpec::required("path", ArgumentKind::Text),
        ArgumentSpec::required(
            "tail",
            ArgumentKind::RawTail { attachments: false },
        ),
    ])
}
#[test]
fn middle_token_replacement_preserves_every_outside_byte() {
    let text = "/load  \"旧目录/中文 😀.json\"  后面的 原始\\正则";
    let cursor = text.find('中').unwrap();
    let context = syntax().locate(text, cursor).unwrap();
    let edit = context.edit(text, "新 目录/😀.json", true).unwrap();
    let mut output = text.to_owned();
    let target = edit.apply(&mut output).unwrap();
    assert!(output.starts_with(&text[..context.range.start]));
    assert!(output.ends_with(&text[context.range.end..]));
    assert_eq!(target, context.range.start + edit.replacement.len());
    assert_eq!(tokenize(&output)[1].value, "新 目录/😀.json");
}
#[test]
fn quotation_round_trips_combinations_and_windows_paths() {
    let parts = ["", "a", " ", "中", "😀", "'", "\"", "\\", "C:\\Users\\"];
    for a in parts {
        for b in parts {
            for c in parts {
                let value = format!("{a}{b}{c}");
                let quoted = quote_value(&value).unwrap();
                let tokens = tokenize(&quoted);
                assert_eq!(tokens.len(), 1, "{quoted}");
                assert_eq!(tokens[0].value, value);
                assert_eq!(tokens[0].quote, Quote::None);
            }
        }
    }
}
#[test]
fn arbitrary_utf8_cursor_positions_do_not_panic_or_cross_tokens() {
    let parts = ["", "a", "'", "\"", " ", "😀", "中", "\\", "--", "\n"];
    for a in parts {
        for b in parts {
            for c in parts {
                let text = format!("/load {a}{b}{c}");
                for cursor in 0..=text.len() {
                    if let Some(context) = syntax().locate(&text, cursor) {
                        let edit = context.edit(&text, "目标", true).unwrap();
                        let mut output = text.clone();
                        edit.apply(&mut output).unwrap();
                        assert_eq!(&output[..edit.start], &text[..edit.start]);
                        assert!(output.ends_with(&text[edit.end..]));
                    }
                }
            }
        }
    }
}
#[test]
fn raw_tail_is_not_decoded_and_does_not_offer_options_or_paths() {
    let text = "/load file.json  ^@C:\\path  \"[未闭合](.*)$";
    let parsed = syntax().parse(text).unwrap();
    assert_eq!(parsed.arguments[1].value, "^@C:\\path  \"[未闭合](.*)$");
    assert!(syntax().locate(text, text.len()).is_none());
    assert!(syntax().parse("/load \"file  body").is_err());
}
#[test]
fn invalid_edits_and_control_characters_are_rejected() {
    for value in ["x\ny", "\u{1b}[31m", "x\0y", "x\ty"] {
        assert!(quote_value(value).is_err());
    }
    let mut text = "中文".to_owned();
    let edit = TextEdit {
        start: 1,
        end: 3,
        replacement: "x".into(),
        cursor: 2,
    };
    assert!(edit.apply(&mut text).is_err());
    assert_eq!(text, "中文");
}
#[test]
fn repeated_and_mutually_exclusive_options_are_rejected() {
    let value =
        ArgumentSpec::required("N", ArgumentKind::Integer { min: 1, max: 8 });
    let syntax = CommandSyntax {
        routes: vec![Route {
            arguments: vec![],
            options: ["--agent", "--workspace"]
                .into_iter()
                .map(|name| OptionSpec {
                    name: name.into(),
                    value: Some(value.clone()),
                    repeatable: false,
                    exclusive_group: Some("scope".into()),
                })
                .collect(),
            placement: OptionPlacement::Anywhere,
        }],
    };
    assert!(syntax.parse("/x --agent 1").is_ok());
    for text in [
        "/x --agent 0",
        "/x --agent 1 --agent 2",
        "/x --agent 1 --workspace 2",
    ] {
        assert!(syntax.parse(text).is_err(), "{text}");
    }
}

#[test]
fn suffix_options_end_the_optional_positional_arguments() {
    let syntax = crate::commands::builtin_syntax("/yolo").unwrap();
    for text in ["/yolo --workspace on", "/yolo --agent 1 on"] {
        assert!(syntax.parse(text).is_err(), "{text}");
    }
    for text in ["/yolo --workspace ", "/yolo --agent 1 "] {
        let context = syntax.locate(text, text.len());
        assert!(context.is_none_or(|context| {
            !context
                .kinds
                .iter()
                .any(|kind| matches!(kind, ArgumentKind::Enum(_)))
        }));
    }
    for text in ["/yolo --workspace", "/yolo on --workspace", "/yolo off"] {
        assert!(syntax.parse(text).is_ok(), "{text}");
    }
}

#[test]
fn no_value_options_reject_unclosed_quotes_during_execution() {
    let syntax = crate::commands::builtin_syntax("/yolo").unwrap();
    for text in ["/yolo on \"--workspace", "/yolo on '--workspace"] {
        assert!(syntax.parse(text).is_err(), "{text}");
        assert!(syntax.locate(text, text.len()).is_some());
    }
}

#[test]
fn explicit_delimiter_preserves_indentation_and_whitespace_only_tail() {
    let syntax = crate::commands::builtin_syntax("/inspect").unwrap();
    for (separator, body) in [
        (" ", "  code\n  next"),
        ("\t", "\tcode"),
        ("\u{2003}", "  中文"),
        ("\n", "  code"),
        (" ", "  "),
        (" ", ""),
    ] {
        let text = format!("/inspect context --{separator}{body}");
        let parsed = syntax.parse(&text).unwrap();
        let tail = parsed
            .arguments
            .iter()
            .find(|argument| argument.id == "临时正文")
            .unwrap();
        assert_eq!(tail.value, body);
        assert_eq!(&text[tail.range.clone()], body);
        assert!(syntax.locate(&text, text.len()).is_none());
    }
    assert!(syntax.parse("/inspect context --").is_err());
}

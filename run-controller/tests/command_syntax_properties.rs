//! 普通参数、选项基数和RawTail组合的生成不变量，保持执行/补全共用语法。
use magumu_run_controller::command_syntax::{
    ArgumentKind, ArgumentSpec, CommandSyntax, OptionPlacement, OptionSpec,
    Route, quote_value,
};
use proptest::prelude::*;

fn printable() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        any::<char>().prop_filter("printable", |c| !c.is_control()),
        0..24,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

fn syntax(
    placement: OptionPlacement,
    repeatable: bool,
    exclusive: bool,
) -> CommandSyntax {
    CommandSyntax {
        routes: vec![Route {
            arguments: vec![ArgumentSpec::required("path", ArgumentKind::Text)],
            options: ["--read", "--write"]
                .into_iter()
                .map(|name| OptionSpec {
                    name: name.into(),
                    value: None,
                    repeatable,
                    exclusive_group: exclusive.then(|| "mode".into()),
                })
                .collect(),
            placement,
        }],
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn placement_repetition_and_exclusion_follow_the_declaration(
        value in printable(),
        placement in 0u8..3,
        repeated in any::<bool>(),
        repeatable in any::<bool>(),
        exclusive in any::<bool>(),
    ) {
        let path = format!("folder/{value}");
        let quoted = quote_value(&path).unwrap();
        let second = if repeated { "--read" } else { "--write" };
        let (placement, input) = match placement {
            0 => (OptionPlacement::Prefix, format!("/probe --read {second} {quoted}")),
            1 => (OptionPlacement::Suffix, format!("/probe {quoted} --read {second}")),
            _ => (OptionPlacement::Anywhere, format!("/probe --read {quoted} {second}")),
        };
        let result = syntax(placement, repeatable, exclusive).parse(&input);
        let valid = if repeated { repeatable } else { !exclusive };
        prop_assert_eq!(result.is_ok(), valid);
        if let Ok(command) = result {
            let found = command.arguments.iter().find(|argument| argument.id == "path").unwrap();
            prop_assert_eq!(&found.value, &path);
        }
    }

    #[test]
    fn generated_path_completion_keeps_the_suffix_byte_exact(
        value in printable(), replacement in printable(),
    ) {
        let path = format!("folder/{value}");
        let quoted = quote_value(&path).unwrap();
        let syntax = syntax(OptionPlacement::Suffix, false, false);
        let input = format!("/probe {quoted} --read");
        let mut cursor = "/probe ".len() + quoted.len() - 1;
        while !input.is_char_boundary(cursor) {
            cursor -= 1;
        }
        let context = syntax.locate(&input, cursor).unwrap();
        prop_assert_eq!(&context.id, "path");
        let replacement = format!("other/{replacement}");
        let edit = context.edit(&input, &replacement, true).unwrap();
        let mut output = input.clone();
        let cursor = edit.apply(&mut output).unwrap();
        prop_assert!(output.is_char_boundary(cursor));
        prop_assert!(output.starts_with(&input[..edit.start]));
        prop_assert!(output.ends_with(&input[edit.end..]));
        let command = syntax.parse(&output).unwrap();
        let found = command.arguments.iter().find(|argument| argument.id == "path").unwrap();
        prop_assert_eq!(&found.value, &replacement);
    }

    #[test]
    fn explicit_raw_tail_retains_every_unicode_scalar(
        body in proptest::collection::vec(any::<char>(), 0..80)
            .prop_map(|chars| chars.into_iter().collect::<String>()),
        separator in prop::sample::select(vec![" ", "\t", "\n", "\u{2003}"]),
    ) {
        let syntax = CommandSyntax::sequence(vec![
            ArgumentSpec::required("path", ArgumentKind::Text),
            ArgumentSpec::required("delimiter", ArgumentKind::Literal("--".into())),
            ArgumentSpec::required("tail", ArgumentKind::RawTail { attachments: false }).optional(),
        ]);
        let input = format!("/probe folder --{separator}{body}");
        let command = syntax.parse(&input).unwrap();
        let found = command.arguments.iter().find(|argument| argument.id == "tail").unwrap();
        prop_assert_eq!(&found.value, &body);
        prop_assert_eq!(&input[found.range.clone()], body.as_str());
    }
}

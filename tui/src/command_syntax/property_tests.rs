//! 属性测试覆盖随机Unicode与任意字节光标，不把有限组合当作全输入证明。
use super::*;
use proptest::prelude::*;

fn text() -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 0..80)
        .prop_map(|characters| characters.into_iter().collect())
}
proptest! {
    #[test]
    fn quoting_round_trips_or_rejects_only_control_characters(value in text()) {
        match quote_value(&value) {
            Ok(quoted) => {
                let tokens = tokenize(&quoted);
                prop_assert_eq!(tokens.len(), 1);
                prop_assert_eq!(&tokens[0].value, &value);
                prop_assert_eq!(tokens[0].quote, Quote::None);
            }
            Err(_) => prop_assert!(value.chars().any(char::is_control)),
        }
    }

    #[test]
    fn arbitrary_byte_cursors_preserve_every_byte_outside_the_token(
        value in text(), offset in any::<usize>(),
    ) {
        let syntax = CommandSyntax::sequence(vec![
            ArgumentSpec::required("value", ArgumentKind::Text),
            ArgumentSpec::required("tail", ArgumentKind::RawTail { attachments: false })
                .optional(),
        ]);
        let input = format!("/probe {value} 原样尾部\\x");
        let cursor = offset % (input.len() + 1);
        if let Some(context) = syntax.locate(&input, cursor) {
            let edit = context.edit(&input, "新值 😀", true).unwrap();
            let mut output = input.clone();
            let target = edit.apply(&mut output).unwrap();
            prop_assert!(output.is_char_boundary(target));
            prop_assert!(output.starts_with(&input[..edit.start]));
            prop_assert!(output.ends_with(&input[edit.end..]));
        }
        // 即使没有候选，执行解析也必须对任意输入安全返回。
        let _ = syntax.parse(&input);
    }
}

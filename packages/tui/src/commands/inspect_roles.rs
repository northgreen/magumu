//! 角色检视命令；省略范围时读取当前角色。
use magumu_session_api::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Current,
    All,
}

pub(crate) fn parse(text: &str) -> Result<Mode> {
    let usage =
        || Error::InvalidArguments("/inspect roles [current|all]".into());
    if crate::command_syntax::tokenize(text)
        .first()
        .map(|token| token.value.as_str())
        != Some("/inspect")
    {
        return Err(usage());
    }
    let parsed = super::builtin_syntax("/inspect")
        .unwrap()
        .parse(text)
        .map_err(|_| usage())?;
    if parsed.arguments.first().map(|arg| arg.value.as_str()) != Some("roles") {
        return Err(usage());
    }
    match parsed.arguments.get(1).map(|arg| arg.value.as_str()) {
        None | Some("current") => Ok(Mode::Current),
        Some("all") => Ok(Mode::All),
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn accepts_modes_and_rejects_extra_arguments(
            space in "[ \\t]{1,5}", all in any::<bool>(),
            extra in "[a-z]{1,20}",
        ) {
            let mode = if all { "all" } else { "current" };
            let text = format!("/inspect{space}roles{space}{mode}");
            let expected = if all { Mode::All } else { Mode::Current };
            prop_assert_eq!(parse(&text).unwrap(), expected);
            prop_assert_eq!(parse("/inspect roles").unwrap(), Mode::Current);
            prop_assert!(parse(&format!("{text} {extra}")).is_err(),
                "角色检查应拒绝多余参数");
            if extra != "all" && extra != "current" {
                let invalid = format!("/inspect roles {extra}");
                prop_assert!(parse(&invalid).is_err());
            }
        }

        #[test]
        fn completes_roles_and_modes(prefix in 0usize..=7) {
            use crate::command_syntax::ArgumentKind;
            let syntax = super::super::builtin_syntax("/inspect").unwrap();
            let context = syntax.locate("/inspect ", 9).unwrap();
            prop_assert!(context.kinds.iter().any(|kind| {
                matches!(kind, ArgumentKind::Literal(word) if word == "roles")
            }), "补全应包含roles子命令");
            let text = format!("/inspect roles {}", &"current"[..prefix]);
            let context = syntax.locate(&text, text.len()).unwrap();
            prop_assert_eq!(context.kinds, vec![ArgumentKind::Enum(
                vec!["current".into(), "all".into()]
            )]);
        }
    }
}

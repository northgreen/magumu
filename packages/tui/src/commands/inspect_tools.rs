//! 工具检视命令的类型化解析；目录读取由受管检视服务负责。
use magumu_session_api::{Error, Result};

/// 工具目录的显示范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// 当前 Agent 的有效工具。
    Enabled,
    /// 当前已注册的完整工具目录。
    All,
}

/// 按共享语法接受完整命令，省略范围时选择有效工具。
pub(crate) fn parse(text: &str) -> Result<Mode> {
    if crate::command_syntax::tokenize(text)
        .first()
        .map(|token| token.value.as_str())
        != Some("/inspect")
    {
        return Err(usage());
    }
    let syntax = super::builtin_syntax("/inspect").unwrap();
    let parsed = syntax.parse(text).map_err(|_| usage())?;
    if parsed.arguments.first().map(|arg| arg.value.as_str()) != Some("tools") {
        return Err(usage());
    }
    match parsed.arguments.get(1).map(|arg| arg.value.as_str()) {
        None | Some("enabled") => Ok(Mode::Enabled),
        Some("all") => Ok(Mode::All),
        _ => Err(usage()),
    }
}

fn usage() -> Error {
    Error::InvalidArguments("/inspect tools [enabled|all]".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn parses_supported_modes_with_command_whitespace(
            space in "[ \\t]{1,5}", all in any::<bool>(),
        ) {
            let mode = if all { "all" } else { "enabled" };
            let input = format!("/inspect{space}tools{space}{mode}");
            let expected = if all { Mode::All } else { Mode::Enabled };
            prop_assert_eq!(parse(&input).unwrap(), expected);
            prop_assert_eq!(parse("/inspect tools").unwrap(), Mode::Enabled);
        }

        #[test]
        fn rejects_unknown_modes_and_every_additional_argument(
            token in "[a-z]{1,24}", all in any::<bool>(),
        ) {
            if token != "all" && token != "enabled" {
                let input = format!("/inspect tools {token}");
                prop_assert!(parse(&input).is_err());
            }
            let mode = if all { "all" } else { "enabled" };
            let input = format!("/inspect tools {mode} {token}");
            prop_assert!(parse(&input).is_err());
        }

        #[test]
        fn completion_offers_tools_then_only_the_two_modes(
            prefix in 0usize..=7,
        ) {
            use crate::command_syntax::ArgumentKind;
            let syntax = super::super::builtin_syntax("/inspect").unwrap();
            let head = "/inspect ";
            let context = syntax.locate(head, head.len()).unwrap();
            prop_assert!(context.kinds.iter().any(|kind| {
                matches!(kind, ArgumentKind::Literal(word) if word == "tools")
            }), "缺少tools命令候选");
            let text = format!("/inspect tools {}", &"enabled"[..prefix]);
            let context = syntax.locate(&text, text.len()).unwrap();
            prop_assert_eq!(context.kinds, vec![ArgumentKind::Enum(
                vec!["enabled".into(), "all".into()]
            )]);
        }
    }
}

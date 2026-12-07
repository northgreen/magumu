//! 显式任务的前置预算选项与原样正文；执行和补全消费同一声明。
use super::*;
use crate::{Command, ContentBlock, Error, Id, TaskBudget};

/// 当前 Agent 的显式任务命令语法；`--` 后按原始字节保存。
pub fn syntax() -> CommandSyntax {
    let options: Vec<_> = [
        "max-model-requests",
        "max-input-tokens",
        "max-output-tokens",
        "max-tool-calls",
    ]
    .into_iter()
    .map(|name| OptionSpec {
        name: format!("--{name}"),
        value: Some(ArgumentSpec::required(
            name,
            ArgumentKind::Integer {
                min: 1,
                max: u64::MAX,
            },
        )),
        repeatable: false,
        exclusive_group: None,
    })
    .collect();
    CommandSyntax {
        routes: vec![
            Route {
                arguments: vec![
                    ArgumentSpec::required(
                        "delimiter",
                        ArgumentKind::Literal("--".into()),
                    ),
                    ArgumentSpec::required(
                        "body",
                        ArgumentKind::RawTail { attachments: false },
                    ),
                ],
                options: options.clone(),
                placement: OptionPlacement::Prefix,
            },
            Route {
                arguments: vec![ArgumentSpec::required(
                    "body",
                    ArgumentKind::RawTail { attachments: false },
                )],
                options,
                placement: OptionPlacement::Prefix,
            },
        ],
    }
}

/// 只解析预算与正文，执行归属由可信当前 Agent 提供。
pub fn command(
    text: &str,
    agent: Id,
    blocks: Vec<ContentBlock>,
) -> crate::Result<Command> {
    let parsed = syntax().parse(text).map_err(Error::InvalidArguments)?;
    let mut budget = TaskBudget::default();
    let mut body = None;
    for argument in parsed.arguments {
        let value = || {
            argument
                .value
                .parse::<u64>()
                .map_err(|_| Error::InvalidArguments(argument.id.clone()))
        };
        match argument.id.as_str() {
            "max-model-requests" => budget.max_model_requests = Some(value()?),
            "max-input-tokens" => budget.max_input_tokens = Some(value()?),
            "max-output-tokens" => budget.max_output_tokens = Some(value()?),
            "max-tool-calls" => budget.max_tool_calls = Some(value()?),
            "body" => body = Some(argument.value),
            _ => {}
        }
    }
    let body =
        body.ok_or_else(|| Error::InvalidArguments("缺少任务正文".into()))?;
    let (title, acceptance) = body
        .split_once('|')
        .map(|(title, acceptance)| (title.to_owned(), acceptance.to_owned()))
        .unwrap_or_else(|| (body.clone(), "由可信用户验收执行结果".into()));
    if title.trim().is_empty() || acceptance.trim().is_empty() {
        return Err(Error::InvalidArguments(
            "任务正文与验收标准须有内容".into(),
        ));
    }
    Ok(Command::StartTask {
        agent,
        title,
        acceptance,
        budget,
        blocks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #[test]
        fn implicit_body_and_budget_share_completion(
            body in "[a-z一-龥][a-z一-龥 ]{0,40}",
            limit in 1u64..1000,
        ) {
            for prefix in ["/task".to_owned(),
                format!("/task --max-tool-calls {limit}")] {
                let text = format!("{prefix} {body}");
                let Command::StartTask { title, budget, .. } =
                    command(&text, 17, vec![]).unwrap()
                    else { unreachable!() };
                prop_assert_eq!(title, body.clone());
                prop_assert_eq!(budget.max_tool_calls,
                    prefix.contains("--").then_some(limit));
            }
            let text = "/task --max-tool";
            let context = syntax().locate(text, text.len()).unwrap();
            prop_assert!(context.kinds.contains(&ArgumentKind::Literal(
                "--max-tool-calls".into(),
            )));
            prop_assert!(command("/task", 17, vec![]).is_err());
            prop_assert!(command("/task -- ", 17, vec![]).is_err());
        }
        #[test]
        fn raw_tail_preserves_spaces_flags_quotes_and_unicode(
            body in "[a-z一-龥][a-z一-龥 \\\"\\\\-]{0,120}",
            limit in 1u64..1000,
        ) {
            let raw = format!("  {body}  --max-tool-calls 0 \"open");
            let text = format!("/task --max-model-requests {limit} -- {raw}|  检查原文  ");
            let Command::StartTask { title, acceptance, budget, .. } =
                command(&text, 17, vec![]).unwrap() else { unreachable!() };
            prop_assert_eq!(title, raw);
            prop_assert_eq!(acceptance, "  检查原文  ");
            prop_assert_eq!(budget.max_model_requests, Some(limit));
            prop_assert_eq!(budget.max_tool_calls, None);
        }
        #[test]
        fn zero_negative_and_duplicate_budgets_are_rejected(limit in 1u64..1000) {
            for value in ["0".to_owned(), "-1".to_owned(),
                format!("{limit} --max-tool-calls {limit}")] {
                let input = format!("/task --max-tool-calls {value} -- body");
                prop_assert!(command(&input, 17, vec![]).is_err());
            }
        }
    }
}

//! 按交互声明解析回答；解析成功后才可消费等待中的回答能力。
use crate::{Error, InteractionKind, Result};

pub(super) fn normalize(
    kind: &InteractionKind,
    answer: String,
) -> Result<String> {
    match kind {
        InteractionKind::Approval { .. } => match answer.as_str() {
            "y" | "yes" | "allow" => Ok("allow".into()),
            "n" | "no" | "deny" => Ok("deny".into()),
            _ => Err(Error::InvalidArguments("answer allow or deny".into())),
        },
        InteractionKind::Question { options, .. } if options.is_empty() => {
            Ok(answer)
        }
        InteractionKind::Question { options, .. } => {
            let resource = options.len() == 3
                && ["allow_once", "recheck", "deny"]
                    .iter()
                    .all(|required| options.iter().any(|v| v == required));
            let selected = match (resource, answer.as_str()) {
                (true, "allow" | "y" | "yes") => "allow_once",
                (true, "n" | "no") => "deny",
                _ => &answer,
            };
            if options.iter().any(|option| option == selected) {
                return Ok(selected.into());
            }
            Err(Error::InvalidArguments(format!(
                "answer must be one of: {}",
                options.join(", ")
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn question(options: Vec<String>) -> InteractionKind {
        InteractionKind::Question {
            question: String::new(),
            options,
        }
    }

    proptest! {
        #[test]
        fn approvals_accept_only_permission_aliases(answer in any::<String>()) {
            let kind = InteractionKind::Approval {
                tool: String::new(),
                arguments: serde_json::Value::Null,
            };
            let result = normalize(&kind, answer.clone());
            match answer.as_str() {
                "y" | "yes" | "allow" => prop_assert_eq!(result.unwrap(), "allow"),
                "n" | "no" | "deny" => prop_assert_eq!(result.unwrap(), "deny"),
                _ => prop_assert!(matches!(result, Err(Error::InvalidArguments(_)))),
            }
        }

        #[test]
        fn incomplete_resource_choices_do_not_enable_aliases(missing in 0..3usize) {
            let mut options = vec!["allow_once".into(), "recheck".into(),
                "deny".into()];
            options.remove(missing);
            let kind = question(options);
            for alias in ["allow", "y", "yes", "n", "no"] {
                prop_assert!(matches!(normalize(&kind, alias.into()),
                    Err(Error::InvalidArguments(_))));
            }
        }

        #[test]
        fn extra_resource_choices_preserve_exact_answers(extra in "[a-z]{1,12}") {
            let kind = question(vec!["allow_once".into(), "recheck".into(),
                "deny".into(), "allow".into(), extra.clone()]);
            prop_assert_eq!(normalize(&kind, "allow".into()).unwrap(), "allow");
            prop_assert_eq!(normalize(&kind, extra.clone()).unwrap(), extra);
        }

        #[test]
        fn free_text_is_preserved(answer in any::<String>()) {
            prop_assert_eq!(normalize(&question(vec![]), answer.clone())
                .unwrap(), answer);
        }

        #[test]
        fn choices_accept_only_exact_members(
            options in prop::collection::vec("[a-z]{1,12}", 1..8),
            answer in any::<String>(),
        ) {
            let result = normalize(&question(options.clone()), answer.clone());
            if options.contains(&answer) {
                prop_assert_eq!(result.unwrap(), answer);
            } else {
                prop_assert!(matches!(result, Err(Error::InvalidArguments(_))));
            }
        }

        #[test]
        fn resource_aliases_follow_declared_options(
            index in 0usize..8,
        ) {
            let kind = question(vec!["allow_once".into(), "recheck".into(),
                "deny".into()]);
            let (input, expected) = [
                ("allow", "allow_once"), ("y", "allow_once"),
                ("yes", "allow_once"), ("allow_once", "allow_once"),
                ("n", "deny"), ("no", "deny"), ("deny", "deny"),
                ("recheck", "recheck"),
            ][index];
            prop_assert_eq!(normalize(&kind, input.into()).unwrap(), expected);
        }
    }
}

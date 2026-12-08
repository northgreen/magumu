use super::*;
use magumu_session_api::command_syntax::quote_value;
use proptest::prelude::*;

proptest! {
    #[test]
    fn parses_positive_decimal(id in 1u64..=u64::MAX) {
        let request = parse_request(&format!("/group {id}"));
        prop_assert_eq!(request.unwrap(), Request::Open(id));
    }

    #[test]
    fn quoted_names_preserve_unicode_and_spaces(
        name in "[一-龥a-zA-Z _\\\\\"]{1,64}",
    ) {
        let name = format!("群 {name}");
        let quoted = quote_value(&name).unwrap();
        let request = parse_request(&format!("/group {quoted}"));
        prop_assert_eq!(request.unwrap(), Request::OpenNamed(name));
    }

    #[test]
    fn rejects_extra_arguments_and_json(
        name in "[一-龥a-z]{1,32}", id in 1u64..=u64::MAX,
    ) {
        let json = serde_json::json!({
            "kind": "Create", "value": { "name": name }
        });
        for text in [
            format!("/group create {name}"),
            format!("/group {id} {name}"),
            format!("/group {json}"),
            format!("/group {}", quote_value(&json.to_string()).unwrap()),
            format!("/groupoo {id}"),
            format!("/group \"{name}"),
        ] {
            prop_assert!(matches!(
                parse_request(&text), Err(Error::InvalidArguments(_))
            ), "接受了非法命令：{}", text);
        }
    }

    #[test]
    fn invalid_numeric_forms_have_explicit_errors(id in 1u64..=u64::MAX) {
        for value in [
            "0".into(), format!("+{id}"), format!("-{id}"),
            format!("{id}.5"), format!("{id}0").repeat(20),
        ] {
            let text = format!("/group {value}");
            prop_assert!(matches!(
                parse_request(&text), Err(Error::InvalidArguments(_))
            ), "接受了非法 ID：{}", value);
        }
    }

    #[test]
    fn list_and_reserved_create_share_the_declared_syntax(
        padding in "[ \t]{0,12}",
    ) {
        prop_assert_eq!(parse_request(&format!("/group{padding}"))
            .unwrap(), Request::List);
        for text in ["/group create", "/group \"create\""] {
            prop_assert_eq!(parse_request(text).unwrap(), Request::Create);
        }
        let spec = command();
        prop_assert!(spec.syntax.validate().is_ok());
        prop_assert!(spec.usage.contains("create"));
        prop_assert!(spec.usage.contains("正整数ID或名称"));
        prop_assert!(!spec.syntax.routes.iter().any(|route| {
            route.arguments.iter().any(|argument| matches!(
                argument.kind, ArgumentKind::RawTail { .. }
            ))
        }), "群命令参数须使用结构化语法");
    }
}

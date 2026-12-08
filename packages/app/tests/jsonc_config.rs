//! 用户 JSONC 与机器严格 JSON 共用类型约束，保持各自的文本边界。
use magumu::configuration::Config;
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn user_config_accepts_comments_while_machine_documents_stay_strict(
        steps in 1usize..1000,
        prompt in "[a-z中😀/ *]{1,30}".prop_filter(
            "有效角色提示词包含非空白字符", |value| !value.trim().is_empty(),
        ),
    ) {
        let mut value = serde_json::to_value(Config::demo()).unwrap();
        value["max_steps"] = json!(steps);
        value["roles"][0]["system_prompt"] = json!(prompt);
        let json = value.to_string();
        let jsonc = format!("/*中😀*/{},//尾\r\n}}", &json[..json.len()-1]);
        let parsed = Config::parse(&jsonc).unwrap();
        prop_assert_eq!(parsed.max_steps, Some(steps));
        prop_assert_eq!(serde_json::to_value(parsed).unwrap(), value);
        prop_assert!(Config::parse_document(&jsonc).is_err());
        prop_assert!(Config::parse_document(&json).is_ok());
    }

    #[test]
    fn blank_role_prompts_are_rejected_at_both_text_boundaries(
        prompt in "[ \t\r\n]{0,12}",
    ) {
        let mut value = serde_json::to_value(Config::demo()).unwrap();
        value["roles"][0]["system_prompt"] = json!(prompt);
        let strict = value.to_string();
        let annotated = format!("/*中文*/{strict}");
        let value = Config::parse_document(&strict).unwrap();
        prop_assert!(Config::from_document(value).is_err());
        prop_assert!(Config::parse(&annotated).is_err());
    }

    #[test]
    fn raw_duplicate_options_are_rejected_at_user_and_machine_boundaries(
        number in any::<u32>(),
    ) {
        let json = format!("{{\"providers\":[{{\"options\":{{\"k\":{number},\
            \"\\u006b\":null}}}}]}}");
        prop_assert!(Config::parse_document(&json).is_err());
        let error = Config::parse(&format!("/*注释*/{json}"))
            .unwrap_err().to_string();
        prop_assert!(error.contains("/providers/0/options/k"));
        prop_assert!(error.contains("duplicate JSON key"));
    }
}

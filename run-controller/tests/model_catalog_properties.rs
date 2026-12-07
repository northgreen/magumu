//! 身份与三态覆盖的独立性质测试；不读取文件或发模型请求。
use magumu_run_controller::{model_catalog::*, model_selection::select};
use proptest::prelude::*;
use serde_json::json;
proptest! {
    #[test]
    fn first_slash_preserves_every_model_path_segment(
        provider in "[a-z][a-z0-9_-]{0,15}",
        segments in prop::collection::vec("[a-z0-9._-]{1,12}", 1..6),
    ) {
        let model = segments.join("/");
        let reference = format!("{provider}/{model}");
        let (parsed_provider, parsed_model) = split_reference(&reference).unwrap();
        prop_assert_eq!(parsed_provider, provider);
        prop_assert_eq!(parsed_model, model);
    }
    #[test]
    fn raw_roundtrip_retains_missing_null_and_explicit_output(
        output in 1usize..100000,
    ) {
        let missing = json!({"model": "org/id", "context_length": 200000});
        let mut null = missing.clone();
        null["max_output_tokens"] = serde_json::Value::Null;
        let mut explicit = missing.clone();
        explicit["max_output_tokens"] = json!(output);
        for (value, expected) in [
            (missing, FieldOverride::Missing),
            (null, FieldOverride::Null),
            (explicit, FieldOverride::Value(output)),
        ] {
            let raw: RawModelDeclaration = serde_json::from_value(value).unwrap();
            prop_assert_eq!(&raw.max_output_tokens, &expected);
            let restored: RawModelDeclaration = serde_json::from_value(
                serde_json::to_value(raw).unwrap(),
            ).unwrap();
            prop_assert_eq!(restored.max_output_tokens, expected);
        }
    }
    #[test]
    fn missing_default_never_reorders_published_models(
        values in prop::collection::vec("[a-z]{1,12}", 1..32),
    ) {
        let available = values.into_iter()
            .map(|id| format!("provider/{id}")).collect::<Vec<_>>();
        let choice = select(Some("missing/model"), Some("missing/default"),
            &available).unwrap();
        prop_assert_eq!(&choice.resolved, &available[0]);
        prop_assert_eq!(choice.reason, "first_available");
    }
}

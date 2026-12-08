#![cfg(feature = "runtime")]
//! 注册Schema的严格方言与调用边界属性。
use magumu_tools_provider::runtime::schema::{check_schema, validate};
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn subset_and_standard_enforce_the_same_integer_boundary(
        minimum in 1i64..100_000, extra in "[a-z]{1,20}",
    ) {
        let mut schema = json!({
            "type": "object", "properties": {
                "value": {"type": "integer", "minimum": minimum}
            }, "required": ["value"], "additionalProperties": false
        });
        for standard in [false, true] {
            if standard {
                schema["$schema"] = json!(
                    "https://json-schema.org/draft/2020-12/schema");
            }
            check_schema(&schema).unwrap();
            let at_minimum = json!({"value": minimum});
            prop_assert!(validate(&schema, &at_minimum).is_ok());
            let below = json!({"value": minimum - 1});
            prop_assert!(validate(&schema, &below).is_err());
            let mut unknown = json!({"value": minimum});
            unknown[format!("extra_{extra}")] = json!(true);
            prop_assert!(validate(&schema, &unknown).is_err());
        }
    }
    #[test]
    fn standard_rejects_remote_references_before_retrieval(
        host in "[a-z]{1,20}",
    ) {
        let schema = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$ref": format!("https://{host}.invalid/schema")
        });
        prop_assert!(check_schema(&schema).is_err());
    }
}

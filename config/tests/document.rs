//! 生成嵌套 JSONC，确认文本扩展与严格 JSON 边界互相隔离。
use composition_config::ParsedDocument;
use proptest::prelude::*;
use serde_json::{Value, json};

fn values() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<String>().prop_map(Value::String),
        Just(Value::Null),
    ];
    leaf.prop_recursive(4, 64, 8, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..8)
                .prop_map(Value::Array),
            proptest::collection::btree_map(any::<String>(), inner, 0..8)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

/// 只装饰语法节点；字符串原样序列化，注释符号可出现在内容中。
fn decorate(value: &Value, comment: &str) -> String {
    match value {
        Value::Array(array) => format!(
            "[{comment}{}]",
            array
                .iter()
                .map(|v| format!("{}{comment},{comment}", decorate(v, comment)))
                .collect::<String>()
        ),
        Value::Object(object) => format!(
            "{{{comment}{}}}",
            object
                .iter()
                .map(|(k, v)| format!(
                    "{}{comment}:{comment}{}{comment},{comment}",
                    serde_json::to_string(k).unwrap(),
                    decorate(v, comment)
                ))
                .collect::<String>()
        ),
        _ => serde_json::to_string(value).unwrap(),
    }
}

proptest! {
    #[test]
    fn schema_unknown_fields_keep_their_full_original_pointer(
        suffix in "[a-z~/]{1,20}", number in any::<u32>(),
    ) {
        let key = format!("unknown-{suffix}");
        let value = json!({(key.clone()): number});
        let parsed = ParsedDocument::parse(&decorate(&value, "/*中*/"))
            .unwrap();
        let definition = composition_config::Definition::new("probe", json!({
            "description": "生成的严格对象", "type": "object",
            "additionalProperties": false,
        })).unwrap().compile().unwrap();
        let error = definition.validate(parsed.value()).unwrap_err();
        let pointer = format!("/{}", key.replace('~', "~0")
            .replace('/', "~1"));
        prop_assert_eq!(&error.pointer, &pointer);
        let located = parsed.error(&error.pointer, error.constraint);
        prop_assert_eq!(located.pointer, pointer);
        prop_assert!(located.position.offset > 0);
    }

    #[test]
    fn escaped_equivalent_names_are_duplicates(byte in b'a'..=b'z') {
        let character = char::from(byte);
        let text = format!("{{\"{character}\":1,\"\\u00{byte:02x}\":2,}}");
        let error = ParsedDocument::parse(&text).err().unwrap();
        prop_assert_eq!(error.pointer, format!("/{character}"));
        prop_assert_eq!(error.reason, "duplicate JSON key");
    }

    #[test]
    fn bom_and_all_line_endings_keep_original_positions(
        style in 0..3usize, value in any::<i32>(),
    ) {
        let newline = ["\n", "\r\n", "\r"][style];
        let text = format!("\u{feff}//中😀{newline}{{\"n\":{value},}}");
        let parsed = ParsedDocument::parse(&text).unwrap();
        prop_assert_eq!(parsed.value(), &json!({"n": value}));
        let position = parsed.error("/n", "probe").position;
        prop_assert_eq!(position.line, 2);
        prop_assert_eq!(position.column, 6);
        prop_assert_eq!(&text[position.offset..], format!("{value},}}"));
    }

    #[test]
    fn arbitrary_unicode_input_has_a_total_error_boundary(text in any::<String>()) {
        let _result = ParsedDocument::parse(&text);
    }

    #[test]
    fn comments_and_trailing_commas_preserve_values(
        value in values(), crlf in any::<bool>(),
        comment in "[a-zA-Z中😀 ]{0,40}",
    ) {
        let newline = if crlf { "\r\n" } else { "\n" };
        let comment = format!("/*{comment}*/ //{comment}{newline}");
        let text = format!("{comment}{}{comment}", decorate(&value, &comment));
        let parsed = ParsedDocument::parse(&text).unwrap();
        prop_assert_eq!(parsed.value(), &value);
    }

    #[test]
    fn duplicate_escaped_keys_retain_nested_pointer(
        key in any::<String>(), value in values(), crlf in any::<bool>(),
    ) {
        let encoded = serde_json::to_string(&key).unwrap();
        let value = serde_json::to_string(&value).unwrap();
        let newline = if crlf { "\r\n" } else { "\n" };
        let prefix = format!("{{\"options\":{{{encoded}:{value},{newline}/*中😀*/ ");
        let text = format!("{prefix}{encoded}:null,}}}}");
        let error = ParsedDocument::parse(&text).err().unwrap();
        prop_assert_eq!(&error.reason, "duplicate JSON key");
        prop_assert_eq!(error.position.offset, prefix.len());
        prop_assert_eq!(error.position.line, 2);
        prop_assert_eq!(error.position.column, 8);
        let pointer = format!("/options/{}", key.replace('~', "~0")
            .replace('/', "~1"));
        prop_assert_eq!(error.pointer, pointer);
    }

    #[test]
    fn string_comment_markers_and_escapes_survive(s in any::<String>()) {
        let value = json!({"s": format!("{s}// /* */ \\\" \\u1234")});
        let parsed = ParsedDocument::parse(&decorate(&value, "/*ok*/"))
            .unwrap();
        prop_assert_eq!(parsed.value(), &value);
    }

    #[test]
    fn malformed_syntax_is_rejected(n in any::<i32>()) {
        for text in [format!("[{n},,]"), format!("{{\"n\":{n},,}}"),
            format!("[{n}] /*"), format!("[{n}] true")]
        {
            prop_assert!(ParsedDocument::parse(&text).is_err());
        }
    }
}

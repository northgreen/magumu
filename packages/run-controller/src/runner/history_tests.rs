//! 原始正文分页、版本冲突和错误字段的独立边界回归。
use super::*;

fn page(text: &str, args: Value) -> Value {
    let result = paginate(
        json!({"run": 19, "call": "read"}),
        vec![],
        "output",
        text,
        &args,
    )
    .unwrap();
    let Authorization::Special(value) = result else {
        panic!("history must produce structured data");
    };
    value
}

#[test]
fn raw_output_json_is_encoded_once_and_version_checked() {
    let text = "中文😀\r\n\"quoted\"";
    assert_eq!(raw_value(Some(&json!(text))).unwrap(), text);
    let object = json!({"text": text, "complete": false});
    let raw = raw_value(Some(&object)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), object);
    let first = page(&raw, json!({"limit": 4}));
    let second = page(
        &raw,
        json!({
            "offset": 4,
            "version": first["version"]
        }),
    );
    assert_eq!(
        format!(
            "{}{}",
            first["text"].as_str().unwrap(),
            second["text"].as_str().unwrap()
        ),
        raw
    );
    assert!(matches!(
        paginate(
            json!({"run": 19, "call": "read"}),
            vec![],
            "output",
            "changed",
            &json!({"version": first["version"]})
        ),
        Err(Error::SourceChanged { .. })
    ));
}

#[test]
fn error_body_preserves_type_and_fields() {
    let error = Error::SourceChanged {
        expected: "before".into(),
        actual: "after".into(),
    };
    let raw = serde_json::to_string(&error).unwrap();
    let result = page(&raw, json!({"limit": 8192}));
    let restored: Error =
        serde_json::from_str(result["text"].as_str().unwrap()).unwrap();
    assert_eq!(restored, error);
}

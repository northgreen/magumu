//! 直接测试Fluent语序、复数、回退和失败原子性，不以两套同源代码互证。
use crate::*;

fn message(id: &str) -> Message {
    Message {
        namespace: "sample".into(),
        id: id.into(),
        arguments: Arguments::new(),
    }
}

fn resources() -> CatalogBuilder {
    let mut builder = CatalogBuilder::default();
    builder
        .register(
            "sample",
            Locale::Chinese,
            "ready = 已就绪\nonly-chinese = 中文基线\n".into(),
        )
        .unwrap();
    builder
        .register("sample", Locale::English, "ready = Ready\n".into())
        .unwrap();
    builder
}

#[test]
fn locale_fallback_and_unknown_ids_are_explicit() {
    let catalog = resources().build(7).unwrap();
    let ready = catalog.format(Locale::English, &message("ready")).unwrap();
    assert_eq!(ready.text, "Ready");
    assert_eq!(ready.revision, 7);
    assert!(!ready.fallback);

    let fallback = catalog
        .format(Locale::English, &message("only-chinese"))
        .unwrap();
    assert_eq!(fallback.text, "中文基线");
    assert_eq!(fallback.language, Locale::Chinese);
    assert!(fallback.fallback);
    assert!(matches!(
        catalog.format(Locale::English, &message("absent")),
        Err(Error::MissingMessage(_))
    ));
}

#[test]
fn fluent_controls_word_order_and_plural_without_string_concatenation() {
    let mut builder = resources();
    builder
        .register(
            "sample",
            Locale::Chinese,
            "pending = { $name } 有 { $count } 项请求\n".into(),
        )
        .unwrap();
    builder
        .register(
            "sample",
            Locale::English,
            concat!(
                "pending = { $count ->\n",
                "    [one] One request for { $name }\n",
                "   *[other] { $count } requests for { $name }\n",
                "}\n",
            )
            .into(),
        )
        .unwrap();
    let catalog = builder.build(1).unwrap();
    let mut request = message("pending");
    request
        .arguments
        .insert("name".into(), Argument::Text("中文 agent".into()));
    for (count, expected) in [
        (1.0, "One request for 中文 agent"),
        (3.0, "3 requests for 中文 agent"),
    ] {
        request
            .arguments
            .insert("count".into(), Argument::Number(count));
        assert_eq!(
            catalog.format(Locale::English, &request).unwrap().text,
            expected
        );
    }
    request.arguments.remove("count");
    assert!(matches!(
        catalog.format(Locale::English, &request),
        Err(Error::Format(_))
    ));
}

#[test]
fn every_message_requires_a_chinese_value_after_overrides() {
    let mut builder = resources();
    builder
        .register("sample", Locale::English, "new-id = New\n".into())
        .unwrap();
    assert!(matches!(
        builder.build(2),
        Err(Error::MissingBaseline(id)) if id == "sample/new-id"
    ));
    builder
        .register(
            "sample",
            Locale::Chinese,
            "new-id =\n    .title = 仅属性\n".into(),
        )
        .unwrap();
    assert!(matches!(builder.build(2), Err(Error::MissingBaseline(_))));
    builder
        .override_resource(
            "sample",
            Locale::Chinese,
            "new-id = 新消息\n".into(),
        )
        .unwrap();
    assert!(builder.build(2).is_ok());
}

#[test]
fn attributes_only_translation_falls_back_to_the_chinese_value() {
    let mut builder = resources();
    builder
        .override_resource(
            "sample",
            Locale::English,
            "ready =\n    .title = Title only\n".into(),
        )
        .unwrap();
    let formatted = builder
        .build(2)
        .unwrap()
        .format(Locale::English, &message("ready"))
        .unwrap();
    assert_eq!(formatted.text, "已就绪");
    assert_eq!(formatted.language, Locale::Chinese);
    assert!(formatted.fallback);
}

#[test]
fn candidate_failures_and_overrides_do_not_mutate_existing_snapshots() {
    let builder = resources();
    let old = builder.build(1).unwrap();
    let mut candidate = builder.clone();
    assert!(matches!(
        candidate.override_resource(
            "sample",
            Locale::Chinese,
            "ready = 第一条\nready = 第二条\n".into()
        ),
        Err(Error::DuplicateMessage(_))
    ));
    assert!(matches!(
        candidate.register("sample", Locale::Chinese, "bad = {".into()),
        Err(Error::InvalidResource(_))
    ));
    candidate
        .register("sample", Locale::Chinese, "ready = 重复\n".into())
        .unwrap();
    assert!(matches!(
        candidate.build(2),
        Err(Error::DuplicateMessage(_))
    ));
    assert_eq!(
        old.format(Locale::Chinese, &message("ready")).unwrap().text,
        "已就绪"
    );
    let mut candidate = builder;
    candidate
        .override_resource(
            "sample",
            Locale::Chinese,
            "ready = 用户覆盖\n".into(),
        )
        .unwrap();
    let new = candidate.build(2).unwrap();
    assert_eq!(
        new.format(Locale::Chinese, &message("ready")).unwrap().text,
        "用户覆盖"
    );
    assert_eq!(old.revision(), 1);
}

#[test]
fn identities_baseline_nonfinite_arguments_and_budgets_are_checked() {
    let mut builder = resources();
    assert!(matches!(
        builder.register("bad/namespace", Locale::Chinese, "a = A\n".into()),
        Err(Error::InvalidIdentity(_))
    ));
    assert!(matches!(
        builder.register("sample", Locale::Chinese, "x".repeat(262_145)),
        Err(Error::Limit(_))
    ));
    let mut orphan = CatalogBuilder::default();
    orphan
        .register("orphan", Locale::English, "ready = Ready\n".into())
        .unwrap();
    assert!(matches!(orphan.build(1), Err(Error::MissingBaseline(_))));
    let mut query = message("ready");
    query
        .arguments
        .insert("count".into(), Argument::Number(f64::NAN));
    assert!(matches!(
        builder.build(1).unwrap().format(Locale::Chinese, &query),
        Err(Error::Format(_))
    ));
}

#[test]
fn settings_keep_ui_language_independent_and_reject_unknown_fields() {
    let default: Settings = serde_json::from_str("{}").unwrap();
    assert_eq!(default.language, Locale::Chinese);
    let english: Settings =
        serde_json::from_str(r#"{"language":"en-US"}"#).unwrap();
    assert_eq!(english.language, Locale::English);
    for invalid in [
        r#"{"language":"automatic"}"#,
        r#"{"language":null}"#,
        r#"{"system_prompt_language":"en-US"}"#,
    ] {
        assert!(serde_json::from_str::<Settings>(invalid).is_err());
    }
}

//! 真实core调用验证声明/配色权限分离及退役回收
use composition_compat::{ComponentValue, Value};
use composition_host::Application;
use magumu_tui::{
    components::appearance::{self, CONTROL, HIGHLIGHTS, THEME},
    scene::highlight::{Assignment, Declaration, Effect, Theme},
};
use std::collections::BTreeMap;

#[tokio::test]
async fn declaration_and_theme_are_separate_capabilities_and_failed_updates_preserve_style()
 {
    tokio::task::LocalSet::new()
        .run_until(verify_appearance())
        .await;
}
async fn verify_appearance() {
    let app = Application::new();
    app.start().await.unwrap();
    let root = app.scope_root("appearance.root", vec![]).await.unwrap();
    let (changes, _) = tokio::sync::watch::channel(0);
    let appearance = appearance::install(&app, &root.context(), changes)
        .await
        .unwrap();
    let component = app
        .scope_root("content", vec![HIGHLIGHTS.into(), THEME.into()])
        .await
        .unwrap();
    let directory = component.require(HIGHLIGHTS).await.unwrap();
    let public_theme = component.require(THEME).await.unwrap();
    assert!(
        component.require(CONTROL).await.is_err(),
        "读取主题不能获得配色控制"
    );
    let groups = vec![Declaration {
        name: "sample.title".into(),
        purpose: "标题".into(),
    }];
    let mut invalid = groups.clone().into_value().unwrap();
    let Value::List(values) = &mut invalid else {
        panic!("declarations list")
    };
    let Value::Record { fields, .. } = &mut values[0] else {
        panic!("declaration record")
    };
    fields.insert("foreground".into(), Value::String("red".into()));
    assert!(
        component
            .call(&directory, "declare", vec![invalid])
            .await
            .is_err()
    );
    component
        .call(&directory, "declare", vec![groups.into_value().unwrap()])
        .await
        .unwrap();
    assert!(
        appearance
            .groups(component.context().identity())
            .contains("sample.title")
    );
    let snapshot = component
        .call(&directory, "snapshot", vec![])
        .await
        .unwrap();
    let snapshot =
        appearance::HighlightsSnapshot::from_value(snapshot).unwrap();
    assert_eq!(snapshot.unassigned, vec!["sample.title"]);

    let colors = app
        .scope_root("theme.provider", vec![CONTROL.into()])
        .await
        .unwrap();
    let writer = colors.require(CONTROL).await.unwrap();
    let theme = Theme {
        palette: BTreeMap::from([("accent".into(), "#76d7b4".into())]),
        groups: BTreeMap::from([(
            "sample.title".into(),
            Assignment::Style {
                foreground: Some("accent".into()),
                background: None,
                add: vec![Effect::Bold],
                remove: vec![],
            },
        )]),
    };
    let initial_revision = appearance.theme().revision;
    colors
        .call(
            &writer,
            "replace",
            vec![
                Value::Unsigned(initial_revision),
                theme.clone().into_value().unwrap(),
            ],
        )
        .await
        .unwrap();
    let before = appearance.theme();
    assert_eq!(before.revision, initial_revision + 1);
    assert!(before.assigned("sample.title"));
    assert!(
        colors
            .call(
                &writer,
                "replace",
                vec![Value::Unsigned(0), theme.clone().into_value().unwrap()]
            )
            .await
            .is_err(),
        "旧revision不能覆盖主题"
    );
    let invalid = Theme {
        palette: BTreeMap::new(),
        groups: BTreeMap::from([(
            "a".into(),
            Assignment::Link { group: "a".into() },
        )]),
    };
    assert!(
        colors
            .call(
                &writer,
                "replace",
                vec![
                    Value::Unsigned(before.revision),
                    invalid.into_value().unwrap(),
                ]
            )
            .await
            .is_err()
    );
    assert!(std::sync::Arc::ptr_eq(&before, &appearance.theme()));

    let identity = component.context().identity();
    component.close().await.unwrap();
    assert!(
        appearance.groups(identity).is_empty(),
        "内容组件退役撤销组声明"
    );
    assert!(
        appearance.theme().assigned("sample.title"),
        "声明与配色生命周期不能互相删除"
    );
    let fresh = app.scope_root("fresh", vec![THEME.into()]).await.unwrap();
    assert!(
        fresh
            .call(
                &public_theme,
                "replace",
                vec![Value::Unsigned(1), theme.into_value().unwrap()]
            )
            .await
            .is_err()
    );
    fresh.close().await.unwrap();
    colors.close().await.unwrap();
    root.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

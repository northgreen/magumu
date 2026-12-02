use super::fixture::{Fixture, cell};
use composition_compat::ExportObject;
use magumu_tui::{
    components::{appearance, theme_provider},
    scene::highlight::{Assignment, ColorMode, Declaration},
};
use std::{cell::RefCell, rc::Rc, time::Duration};

async fn wait_revision(appearance: &appearance::Appearance, revision: u64) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while appearance.theme().revision == revision {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn same_provider_revision_refreshes_and_bad_candidates_keep_old_theme() {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new()
        .run_until(check_provider())
        .await;
}
async fn check_provider() {
    let fixture = Fixture::mount().await;
    fixture.history().await;
    let appearance = fixture.desktop.appearance().unwrap();
    let mut settings = appearance.snapshot().settings;
    settings.theme = "provider".into();
    settings.color_mode = ColorMode::Truecolor;
    appearance
        .configure(appearance.theme().revision, settings)
        .await
        .unwrap();
    let source = Rc::new(RefCell::new(theme_provider::ProviderSnapshot {
        revision: 1,
        theme: theme_provider::builtin_theme("frappe").unwrap(),
    }));
    let mutable = source.clone();
    let provider = fixture
        .app
        .provide(
            theme_provider::revisioned_contract(),
            move |owner, executor| {
                let service =
                    Rc::new(theme_provider::RevisionedThemeProvider {
                        source: mutable.clone(),
                    });
                Box::pin(async move { service.export(&executor, owner) })
            },
        )
        .await
        .unwrap();
    wait_revision(&appearance, appearance.theme().revision).await;
    update_provider(&fixture, &appearance, &source).await;
    let content = check_declarations(&fixture, &appearance).await;
    check_bad_candidate(&appearance, &source).await;
    content.close().await.unwrap();
    assert!(
        appearance
            .snapshot()
            .diagnostics
            .iter()
            .filter(|group| group.group.starts_with("extension."))
            .all(|group| group.declarations.is_empty())
    );
    assert!(appearance.theme().assigned("extension.loaded"));
    provider.retire().await.unwrap();
    let retained = appearance.theme();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        std::sync::Arc::ptr_eq(&retained, &appearance.theme()),
        "v3卸载不能由仍装载的默认v2覆盖最后有效画面"
    );
    fixture.close().await;
}
async fn update_provider(
    fixture: &Fixture,
    appearance: &appearance::Appearance,
    source: &Rc<RefCell<theme_provider::ProviderSnapshot>>,
) {
    let revision = appearance.theme().revision;
    source.borrow_mut().theme.groups.insert(
        "extension.loaded".into(),
        Assignment::Style {
            foreground: Some("red".into()),
            background: None,
            add: vec![],
            remove: vec![],
        },
    );
    source.borrow_mut().theme.groups.insert(
        "markdown.heading".into(),
        Assignment::Link {
            group: "extension.loaded".into(),
        },
    );
    source.borrow_mut().revision = 2;
    wait_revision(appearance, revision).await;
    let cells = fixture.frame().await;
    assert_eq!(
        cell(&cells, "THEME_HEADING").fg,
        theme_provider::builtin_theme("frappe")
            .unwrap()
            .compile(0)
            .unwrap()
            .style("diagnostic.error")
            .fg
            .unwrap()
    );
    assert_eq!(appearance.snapshot().provider_revision, Some(2));
}
async fn check_declarations(
    fixture: &Fixture,
    appearance: &appearance::Appearance,
) -> composition_host::Scope {
    let content = fixture
        .app
        .scope_root("theme.test.content", vec![appearance::HIGHLIGHTS.into()])
        .await
        .unwrap();
    let object = content.require(appearance::HIGHLIGHTS).await.unwrap();
    let declarations =
        appearance::HighlightsServiceClient::new(object, content.context())
            .unwrap();
    declarations
        .declare(vec![
            Declaration {
                name: "extension.loaded".into(),
                purpose: "动态标题".into(),
            },
            Declaration {
                name: "extension.missing".into(),
                purpose: "缺失诊断".into(),
            },
        ])
        .await
        .unwrap();
    let second = fixture
        .app
        .scope_root("theme.second", vec![appearance::HIGHLIGHTS.into()])
        .await
        .unwrap();
    let object = second.require(appearance::HIGHLIGHTS).await.unwrap();
    appearance::HighlightsServiceClient::new(object, second.context())
        .unwrap()
        .declare(vec![Declaration {
            name: "extension.missing".into(),
            purpose: "另一所有者用途".into(),
        }])
        .await
        .unwrap();
    let diagnostics = appearance.snapshot().diagnostics;
    let missing = diagnostics
        .iter()
        .filter(|group| !group.assigned)
        .collect::<Vec<_>>();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].declarations.len(), 2);
    assert!(
        missing[0]
            .declarations
            .iter()
            .any(|source| source.contains("缺失诊断"))
    );
    assert!(
        missing[0]
            .declarations
            .iter()
            .any(|source| source.contains("另一所有者用途"))
    );
    second.close().await.unwrap();
    content
}
async fn check_bad_candidate(
    appearance: &appearance::Appearance,
    source: &Rc<RefCell<theme_provider::ProviderSnapshot>>,
) {
    let valid = appearance.theme();
    source.borrow_mut().theme.groups.insert(
        "broken".into(),
        Assignment::Link {
            group: "absent".into(),
        },
    );
    source.borrow_mut().revision = 3;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(std::sync::Arc::ptr_eq(&valid, &appearance.theme()));
    assert_eq!(appearance.snapshot().provider_revision, Some(2));
    assert_eq!(appearance.snapshot().attempted_provider_revision, Some(3));
    assert!(appearance.snapshot().source_error.is_some());
    source.borrow_mut().theme.groups.remove("broken");
    source.borrow_mut().revision = 4;
    wait_revision(appearance, valid.revision).await;
    assert_eq!(appearance.snapshot().provider_revision, Some(4));
    assert!(appearance.snapshot().source_error.is_none());
}

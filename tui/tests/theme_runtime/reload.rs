use super::fixture::{Fixture, cell};
use composition_compat::{ExportObject, Result, component_interface};
use magumu_tui::{
    components::{appearance, theme_provider},
    scene::highlight::{Assignment, ColorMode, Theme},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

struct MutableV2 {
    source: Rc<RefCell<Theme>>,
    calls: Rc<Cell<u64>>,
}
#[component_interface(namespace = "ui", name = "theme_provider", version = 2)]
impl MutableV2 {
    pub fn snapshot(&self) -> Result<Theme> {
        self.calls.set(self.calls.get() + 1);
        Ok(self.source.borrow().clone())
    }
}
#[tokio::test]
async fn explicit_reload_reads_same_v2_provider_and_reapplies_user_overrides() {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new().run_until(check_reload()).await;
}
async fn check_reload() {
    let fixture = Fixture::mount().await;
    fixture.history().await;
    let old = fixture
        .app
        .provider(theme_provider::INTERFACE)
        .await
        .unwrap()
        .unwrap();
    fixture.app.retire(old.fiber).await.unwrap();
    let source = Rc::new(RefCell::new(
        theme_provider::builtin_theme("frappe").unwrap(),
    ));
    let calls = Rc::new(Cell::new(0));
    let service = Rc::new(MutableV2 {
        source: source.clone(),
        calls: calls.clone(),
    });
    let provider = fixture
        .app
        .provide(MutableV2::contract(), move |owner, executor| {
            let service = service.clone();
            Box::pin(async move { service.export(&executor, owner) })
        })
        .await
        .unwrap();
    let appearance = fixture.desktop.appearance().unwrap();
    appearance
        .select(appearance.theme().revision, "provider")
        .await
        .unwrap();
    appearance
        .reload(&fixture.app, &fixture.desktop.owner_context())
        .await
        .unwrap();
    let mut settings = appearance.snapshot().settings;
    settings.color_mode = ColorMode::Truecolor;
    settings
        .overrides
        .palette
        .insert("red".into(), "#010203".into());
    settings.overrides.groups.insert(
        "markdown.heading".into(),
        Assignment::Link {
            group: "diagnostic.error".into(),
        },
    );
    appearance
        .configure(appearance.theme().revision, settings.clone())
        .await
        .unwrap();
    appearance
        .reload(&fixture.app, &fixture.desktop.owner_context())
        .await
        .unwrap();
    check_reloaded(&fixture, &appearance, &source, &calls).await;
    assert_eq!(appearance.snapshot().settings, settings);
    provider.retire().await.unwrap();
    let retained = appearance.theme();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(std::sync::Arc::ptr_eq(&retained, &appearance.theme()));
    fixture.close().await;
}
async fn check_reloaded(
    fixture: &Fixture,
    appearance: &appearance::Appearance,
    source: &Rc<RefCell<Theme>>,
    calls: &Cell<u64>,
) {
    let before = calls.get();
    source.borrow_mut().groups.insert(
        "diagnostic.error".into(),
        Assignment::Style {
            foreground: Some("blue".into()),
            background: None,
            add: vec![],
            remove: vec![],
        },
    );
    source.borrow_mut().groups.insert(
        "markdown.heading".into(),
        Assignment::Link {
            group: "syntax.string".into(),
        },
    );
    fixture.frame().await;
    assert_eq!(
        calls.get(),
        before,
        "v2内部更新须显式重载，不逐帧调用snapshot"
    );
    appearance
        .reload(&fixture.app, &fixture.desktop.owner_context())
        .await
        .unwrap();
    assert_eq!(calls.get(), before + 1);
    let cells = fixture.frame().await;
    assert_eq!(
        cell(&cells, "THEME_HEADING").fg,
        theme_provider::builtin_theme("frappe")
            .unwrap()
            .compile(0)
            .unwrap()
            .style("diagnostic.info")
            .fg
            .unwrap()
    );
    assert_eq!(appearance.snapshot().theme.palette["red"], "#010203");
    let heading = appearance
        .snapshot()
        .diagnostics
        .into_iter()
        .find(|group| group.group == "markdown.heading")
        .unwrap();
    assert_eq!(heading.assignment_source, "override");
}

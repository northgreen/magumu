use super::fixture::Fixture;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_tui::components::{
    InputAction,
    appearance::{MANAGEMENT, ThemeManagerClient},
};
use std::time::Duration;

#[tokio::test]
async fn slash_commands_and_structured_management_share_one_authority() {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new()
        .run_until(check_commands())
        .await;
}
async fn check_commands() {
    let fixture = Fixture::mount().await;
    fixture.history().await;
    let reader = fixture
        .app
        .scope_root("theme.public", vec!["ui.theme/v2".into()])
        .await
        .unwrap();
    assert!(reader.require(MANAGEMENT).await.is_err());
    reader.close().await.unwrap();
    submit(&fixture, "/theme list").await;
    wait_message(&fixture, "legacy").await;
    submit(&fixture, "/theme select latte").await;
    wait_message(&fixture, "主题 latte").await;
    let host = fixture
        .app
        .scope_root("theme.host", vec![MANAGEMENT.into()])
        .await
        .unwrap();
    let manager =
        ThemeManagerClient::new(host.require(MANAGEMENT).await.unwrap(), host.context()).unwrap();
    let snapshot = manager.snapshot().await.unwrap();
    assert_eq!(snapshot.settings.theme, "latte");
    assert!(manager.list().await.unwrap().contains(&"mocha".into()));
    assert!(matches!(
        manager
            .select(snapshot.revision - 1, "mocha".into())
            .await
            .unwrap(),
        Err(magumu_tui::components::appearance::ThemeFailure::RevisionConflict { .. })
    ));
    assert_eq!(
        manager.snapshot().await.unwrap().revision,
        snapshot.revision
    );
    assert!(matches!(
        manager
            .select(snapshot.revision, "absent".into())
            .await
            .unwrap(),
        Err(magumu_tui::components::appearance::ThemeFailure::UnknownTheme { .. })
    ));
    let mut bad = snapshot.settings.clone();
    bad.overrides.groups.insert(
        "broken".into(),
        magumu_tui::scene::highlight::Assignment::Link {
            group: "absent".into(),
        },
    );
    assert!(matches!(
        manager.configure(snapshot.revision, bad).await.unwrap(),
        Err(magumu_tui::components::appearance::ThemeFailure::InvalidTheme { .. })
    ));
    submit(&fixture, "/theme snapshot").await;
    wait_message(&fixture, "主题 latte · revision").await;
    submit(&fixture, "/theme reload").await;
    wait_message(&fixture, "主题重载").await;
    host.close().await.unwrap();
    fixture.close().await;
}

#[tokio::test]
async fn registered_theme_is_selected_and_revoked_with_its_owner() {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new()
        .run_until(check_registered_theme())
        .await;
}

async fn check_registered_theme() {
    use magumu_tui::components::theme_catalog::{REGISTRY, ThemeRegistryClient};

    let fixture = Fixture::mount().await;
    let host = fixture
        .app
        .scope_root("theme.host", vec![MANAGEMENT.into()])
        .await
        .unwrap();
    let manager =
        ThemeManagerClient::new(host.require(MANAGEMENT).await.unwrap(), host.context()).unwrap();
    let owner = fixture
        .app
        .scope_root("theme.registration", vec![REGISTRY.into()])
        .await
        .unwrap();
    let registry =
        ThemeRegistryClient::new(owner.require(REGISTRY).await.unwrap(), owner.context()).unwrap();
    let identity = tempfile::tempdir().unwrap();
    let name = format!(
        "registered-{}",
        identity.path().file_name().unwrap().to_str().unwrap()
    );
    let before = manager.snapshot().await.unwrap();
    let mut definition = before.theme;
    definition
        .palette
        .insert("registration_probe".into(), "#123456".into());

    registry
        .register(name.clone(), definition.clone())
        .await
        .unwrap();
    assert!(manager.list().await.unwrap().contains(&name));
    assert!(
        manager
            .select(before.revision, name.clone())
            .await
            .unwrap()
            .is_ok()
    );
    let selected = manager.snapshot().await.unwrap();
    assert_eq!(selected.settings.theme, name);
    assert_eq!(selected.theme, definition);

    owner.close().await.unwrap();
    assert!(!manager.list().await.unwrap().contains(&name));
    let retired = manager.snapshot().await.unwrap();
    assert!(retired.revision > selected.revision);
    assert_eq!(retired.settings.theme, "provider");
    assert!(matches!(
        manager.select(retired.revision, name).await.unwrap(),
        Err(magumu_tui::components::appearance::ThemeFailure::UnknownTheme { .. })
    ));
    host.close().await.unwrap();
    fixture.close().await;
}

async fn submit(fixture: &Fixture, text: &str) {
    fixture
        .desktop
        .dispatch(InputAction::Paste(text.into()))
        .await
        .unwrap();
    fixture
        .desktop
        .dispatch(InputAction::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await
        .unwrap();
}
async fn wait_message(fixture: &Fixture, expected: &str) {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if fixture
                .desktop
                .inspect()
                .await
                .unwrap()
                .message
                .contains(expected)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|error| panic!("命令结果未显示 {expected}: {error}"));
}

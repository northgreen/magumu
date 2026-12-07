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
    let manager = ThemeManagerClient::new(
        host.require(MANAGEMENT).await.unwrap(),
        host.context(),
    )
    .unwrap();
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
        Err(
            magumu_tui::components::appearance::ThemeFailure::UnknownTheme { .. }
        )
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
        Err(
            magumu_tui::components::appearance::ThemeFailure::InvalidTheme { .. }
        )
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
    use magumu_tui::components::theme_registry::{
        REGISTRY, ThemeRegistryClient,
    };

    let fixture = Fixture::mount().await;
    let host = fixture
        .app
        .scope_root("theme.host", vec![MANAGEMENT.into()])
        .await
        .unwrap();
    let manager = ThemeManagerClient::new(
        host.require(MANAGEMENT).await.unwrap(),
        host.context(),
    )
    .unwrap();
    let owner = fixture
        .app
        .scope_root("theme.registration", vec![REGISTRY.into()])
        .await
        .unwrap();
    let registry = ThemeRegistryClient::new(
        owner.require(REGISTRY).await.unwrap(),
        owner.context(),
    )
    .unwrap();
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
    assert!(
        registry
            .register(name.clone(), definition.clone())
            .await
            .is_err()
    );
    for reserved in ["frappe", "provider", "", "invalid/name"] {
        assert!(
            registry
                .register(reserved.into(), definition.clone())
                .await
                .is_err()
        );
    }
    let mut invalid = definition.clone();
    invalid.groups.insert(
        "registration.invalid".into(),
        magumu_tui::scene::highlight::Assignment::Link {
            group: "registration.missing".into(),
        },
    );
    assert!(
        registry
            .register(format!("{name}-bad"), invalid)
            .await
            .is_err()
    );
    assert_eq!(manager.snapshot().await.unwrap().revision, before.revision);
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
    let mut settings = selected.settings.clone();
    settings
        .overrides
        .palette
        .insert("blue".into(), "#123456".into());
    settings.color_mode = magumu_tui::scene::highlight::ColorMode::Mono;
    manager
        .configure(selected.revision, settings.clone())
        .await
        .unwrap()
        .unwrap();

    owner.close().await.unwrap();
    assert!(!manager.list().await.unwrap().contains(&name));
    let retired = manager.snapshot().await.unwrap();
    assert!(retired.revision > selected.revision);
    assert_eq!(retired.settings.theme, "frappe");
    assert_eq!(retired.settings.overrides, settings.overrides);
    assert_eq!(retired.settings.color_mode, settings.color_mode);
    assert!(registry.register(name.clone(), definition).await.is_err());
    assert!(matches!(
        manager.select(retired.revision, name).await.unwrap(),
        Err(
            magumu_tui::components::appearance::ThemeFailure::UnknownTheme { .. }
        )
    ));
    host.close().await.unwrap();
    fixture.close().await;
}

#[tokio::test]
async fn official_module_registers_and_retires_all_owned_themes() {
    let _serial = super::fixture::SERIAL.lock().await;
    tokio::task::LocalSet::new()
        .run_until(async {
            use magumu_theme_module::{OfficialThemes, OfficialThemesInputs};
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let owner =
                app.scope_root("official.theme.test", vec![]).await.unwrap();
            let (changes, _) = tokio::sync::watch::channel(0);
            let appearance = magumu_tui::components::appearance::install(
                &app,
                &owner.context(),
                changes,
            )
            .await
            .unwrap();
            assert_eq!(appearance.list(), vec!["frappe"]);
            let module = app
                .install_in::<OfficialThemes>(
                    &owner.context(),
                    OfficialThemesInputs {},
                )
                .await
                .unwrap();
            assert_eq!(
                appearance.list(),
                vec!["frappe", "latte", "legacy", "macchiato", "mocha"]
            );
            for name in ["latte", "frappe", "macchiato", "mocha", "legacy"] {
                appearance
                    .select(appearance.theme().revision, name)
                    .await
                    .unwrap();
                assert_eq!(
                    appearance.snapshot().theme,
                    magumu_theme_module::theme(name).unwrap()
                );
            }
            module.retire().await.unwrap();
            assert_eq!(appearance.list(), vec!["frappe"]);
            assert_eq!(appearance.snapshot().settings.theme, "frappe");
            let module = app
                .install_in::<OfficialThemes>(
                    &owner.context(),
                    OfficialThemesInputs {},
                )
                .await
                .unwrap();
            assert_eq!(appearance.list().len(), 5);
            module.retire().await.unwrap();
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[test]
fn official_module_declares_the_host_registry() {
    use composition_compat::{
        ExportObject, portable::assembly::PortableAssembly,
    };
    use magumu_theme_module::{OfficialThemes, OfficialThemesInputs};
    use magumu_tui::components::theme_registry::{INPUTS, ThemeRegistry};
    let prepared =
        OfficialThemes::prepare_portable(OfficialThemesInputs {}).unwrap();
    let definition = prepared.definition();
    assert_eq!(definition.requires.len(), 1);
    assert_eq!(
        definition.requires[0].target.fingerprint().unwrap(),
        ThemeRegistry::contract().fingerprint().unwrap()
    );
    assert!(definition.types.contains_key(INPUTS));
    definition.validate(prepared.inputs()).unwrap();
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

//! 真正经过core的资源登记、语言选择、权限隔离与owner退役。
use super::*;
use composition_host::{Application, Scope};
use magumu_i18n::{Argument, Arguments, Error, Locale, Message};

pub(super) fn registration(namespace: &str, source: &str) -> Registration {
    Registration {
        namespace: namespace.into(),
        resources: vec![Resource {
            language: Locale::Chinese,
            text: source.into(),
        }],
    }
}

pub(super) fn query(namespace: &str, id: &str) -> Message {
    Message {
        namespace: namespace.into(),
        id: id.into(),
        arguments: Arguments::new(),
    }
}

pub(super) async fn reader(scope: &Scope) -> LocaleServiceClient {
    LocaleServiceClient::new(
        scope.require(INTERFACE).await.unwrap(),
        scope.context(),
    )
    .unwrap()
}

#[tokio::test]
async fn registered_resources_and_language_changes_follow_separate_capabilities()
 {
    tokio::task::LocalSet::new()
        .run_until(check_lifecycle())
        .await;
}

async fn check_lifecycle() {
    let app = Application::new();
    app.start().await.unwrap();
    let root = app.scope_root("locale.root", vec![]).await.unwrap();
    let (changes, _) = tokio::sync::watch::channel(0);
    let localization = install(&app, &root.context(), changes).await.unwrap();
    let owner = app
        .scope_root("locale.publisher", vec![INTERFACE.into()])
        .await
        .unwrap();
    let publisher = reader(&owner).await;
    assert!(owner.require(CONTROL).await.is_err());
    let mut data = registration("sample", "hello = 你好 { $name }\n");
    data.resources.push(Resource {
        language: Locale::English,
        text: "hello = Hello { $name }\n".into(),
    });
    publisher.register(data).await.unwrap().unwrap();

    let observer = app
        .scope_root("locale.observer", vec![INTERFACE.into()])
        .await
        .unwrap();
    let consumer = reader(&observer).await;
    let mut message = query("sample", "hello");
    message
        .arguments
        .insert("name".into(), Argument::Text("Ada".into()));
    assert_eq!(
        consumer
            .format(message.clone())
            .await
            .unwrap()
            .unwrap()
            .text,
        "你好 Ada"
    );
    check_failed_registration(&publisher, &localization).await;

    let control_scope = app
        .scope_root("locale.control", vec![CONTROL.into()])
        .await
        .unwrap();
    let control = LocaleControlClient::new(
        control_scope.require(CONTROL).await.unwrap(),
        control_scope.context(),
    )
    .unwrap();
    let before = control.status().await.unwrap().unwrap();
    control
        .select(before.revision, Locale::English)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        consumer
            .format(message.clone())
            .await
            .unwrap()
            .unwrap()
            .text,
        "Hello Ada"
    );
    assert!(matches!(
        control
            .select(before.revision, Locale::Chinese)
            .await
            .unwrap(),
        Err(Error::RevisionConflict { .. })
    ));

    owner.close().await.unwrap();
    assert!(matches!(
        consumer.format(message).await.unwrap(),
        Err(Error::MissingMessage(_))
    ));
    assert!(
        !consumer
            .status()
            .await
            .unwrap()
            .unwrap()
            .namespaces
            .contains(&"sample".into())
    );
    observer.close().await.unwrap();
    control_scope.close().await.unwrap();
    root.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn check_failed_registration(
    client: &LocaleServiceClient,
    localization: &Localization,
) {
    let before = localization.status().unwrap().revision;
    assert!(matches!(
        client
            .register(registration("ui", "no-agent = Changed\n"))
            .await
            .unwrap(),
        Err(Error::DuplicateMessage(_))
    ));
    assert!(matches!(
        client
            .register(registration("broken", "bad = {"))
            .await
            .unwrap(),
        Err(Error::InvalidResource(_))
    ));
    assert_eq!(localization.status().unwrap().revision, before);
}

#[test]
fn builtin_resources_render_language_specific_labels_and_plural_parameters() {
    let chinese = View::default();
    let english = View {
        catalog: resources::builtin().clone(),
        language: Locale::English,
    };
    assert_eq!(chinese.label("configure-model"), "配置模型后开始");
    assert_eq!(
        english.label("configure-model"),
        "Configure a model to begin"
    );
    assert_eq!(
        english.text(
            "header-counts",
            Arguments::from([
                ("running".into(), Argument::Number(2.0)),
                ("requests".into(), Argument::Number(3.0)),
            ])
        ),
        "2 running · 3 requests"
    );
}

#[test]
fn every_builtin_command_has_a_complete_english_description() {
    let english = View {
        catalog: resources::builtin().clone(),
        language: Locale::English,
    };
    for command in crate::commands::builtins() {
        let id = format!("command-{}", command.name.trim_start_matches('/'));
        let formatted = english
            .catalog
            .format(
                Locale::English,
                &Message {
                    namespace: "ui".into(),
                    id,
                    arguments: Arguments::new(),
                },
            )
            .unwrap();
        assert!(!formatted.fallback, "{}", command.name);
        assert_eq!(
            english.command_description(&command.name, &command.description),
            formatted.text
        );
    }
    assert_eq!(
        english.command_description("/extension", "扩展原文"),
        "扩展原文"
    );
}

#[test]
fn g4_window_english_palette_search_and_submission_share_target() {
    let mut ui = crate::Ui::new(magumu_orchestration::Snapshot::default());
    ui.translation.language = Locale::English;
    crate::actions::execute(
        &mut ui,
        "ui.detail.palette",
        &serde_json::Value::Null,
    )
    .unwrap();
    for character in "ui.which_key.toggle".chars() {
        crate::key_action(
            &mut ui,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(character),
                crossterm::event::KeyModifiers::NONE,
            ),
        )
        .unwrap();
    }
    assert_eq!(ui.focused_kind(), Some(crate::BufferKind::Palette));
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let projection = crate::render::project_buffer(&ui, buffer);
    assert_eq!(projection.items.len(), 1);
    assert!(projection.items[0].text.contains("ui.which_key.toggle"));
    crate::key_action(&mut ui, crate::keymap::parse_key("Enter").unwrap())
        .unwrap();
    assert!(ui.which_key.enabled_override.is_some());
    assert!(ui.snapshot.runs.is_empty());
}

use super::*;

#[test]
fn translated_shell_retains_failure_identity_and_original_diagnostic() {
    let mut ui = crate::Ui::new(magumu_session_api::Snapshot::default());
    ui.translation.language = magumu_i18n::Locale::English;
    let focus = ui.desktop.focused();
    ui.report_editor_failure(Failure::Cancelled);
    assert!(matches!(ui.editor_failure, Some(Failure::Cancelled)));
    assert!(ui.message.starts_with("Editor cancelled"));
    for failure in [
        Failure::Exit(17),
        Failure::InvalidUtf8,
        Failure::Restore("原始恢复错误: EIO".into()),
    ] {
        let diagnostic = failure.to_string();
        let id = failure.message_id();
        ui.report_editor_failure(failure);
        assert_eq!(ui.editor_failure.as_ref().unwrap().message_id(), id);
        assert!(ui.message.contains(&diagnostic));
        assert!(!ui.message.contains("InvalidTransition"));
        assert_eq!(ui.desktop.focused(), focus);
    }
}
#[test]
fn private_files_are_utf8_bounded_and_empty_is_a_value() {
    let file = Temporary::create("原文").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(file.path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    assert_eq!(file.read().unwrap(), "原文");
    std::fs::write(&file.path, "").unwrap();
    assert_eq!(file.read().unwrap(), "");
    std::fs::write(&file.path, [0xff]).unwrap();
    assert!(matches!(file.read(), Err(Failure::InvalidUtf8)));
    let handle = std::fs::File::create(&file.path).unwrap();
    handle.set_len(LIMIT + 1).unwrap();
    assert!(matches!(file.read(), Err(Failure::TooLarge)));
}
#[cfg(unix)]
#[test]
fn replacement_links_are_rejected_and_temp_data_is_removed() {
    let file = Temporary::create("draft").unwrap();
    let directory = file.path.parent().unwrap().to_owned();
    let other = directory.join("other.md");
    std::fs::write(&other, "elsewhere").unwrap();
    std::fs::remove_file(&file.path).unwrap();
    std::os::unix::fs::symlink(&other, &file.path).unwrap();
    assert!(matches!(file.read(), Err(Failure::InvalidFile)));
    drop(file);
    assert!(!directory.exists());
}
#[test]
fn draft_cas_preserves_new_revision_and_accepts_empty_without_switching_focus()
{
    let mut ui = crate::Ui::new(magumu_session_api::Snapshot::default());
    ui.editor_settings.argv = vec!["unused".into()];
    ui.focus_editor().unwrap();
    ui.insert_text("old");
    ui.request_external_editor(None).unwrap();
    let request = ui.editor_request.take().unwrap();
    ui.insert_text(" newer");
    assert!(
        ui.apply_external_draft(request.target, "lost".into())
            .is_err()
    );
    assert_eq!(ui.pane().editor.text, "old newer");
    ui.request_external_editor(None).unwrap();
    let request = ui.editor_request.take().unwrap();
    ui.apply_external_draft(request.target, "".into()).unwrap();
    assert_eq!(ui.pane().editor.text, "");
    assert_eq!(ui.pane().editor.cursor, 0);
    assert_eq!(ui.message, "编辑器内容已应用");
}
#[test]
fn configuration_is_direct_argv_and_rejects_nul() {
    let settings = Settings {
        argv: vec!["/tmp/a b/editor".into(), "$(literal)".into()],
    };
    assert_eq!(settings.command().unwrap(), settings.argv);
    assert!(
        Settings {
            argv: vec!["".into()]
        }
        .validate()
        .is_err()
    );
    assert!(
        Settings {
            argv: vec!["program".into(), "bad\0".into()]
        }
        .validate()
        .is_err()
    );
    assert!(serde_json::from_str::<Settings>(r#"{"shell":"sh"}"#).is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a controlling PTY; run through pty_editor_conflict.py"]
async fn managed_editor_conflict_restores_terminal_and_preserves_concurrent_draft()
 {
    tokio::task::LocalSet::new().run_until(async {
        use crate::components::{DesktopSession, InputAction, TerminalClient};
        use composition_host::Application;
        use magumu_session_api::Snapshot;
        use magumu_run_controller::{DemoModel, Journal, Model, Tools};
        use std::{collections::BTreeMap, rc::Rc};
        let temporary = tempfile::tempdir().unwrap();
        let script = temporary.path().join("editor.py");
        std::fs::write(&script, "import pathlib,sys,time\nr=pathlib.Path(__file__).parent\n(r/'ready').write_text('ready')\nwhile not (r/'release').exists(): time.sleep(0.01)\npathlib.Path(sys.argv[-1]).write_text('late replacement')\n").unwrap();
        let settings=Settings { argv: vec!["/usr/bin/python3".into(),script.to_string_lossy().into()] };
        let application=Application::new(); application.start().await.unwrap();
        let magumu_run_controller::StartedSession { client, runtime: _runtime } = magumu_run_controller::start_in_application(application.clone(),magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([("demo".into(),Rc::new(DemoModel) as Rc<dyn Model>)]),
            Tools::in_application(application.clone()),Journal::memory(),Snapshot::default()).unwrap();
        let desktop=DesktopSession::mount(&client,crate::Bindings::default().with_external_editor(settings).unwrap()).await.unwrap();
        let terminal=TerminalClient::mount(&desktop).await.unwrap();
        desktop.dispatch(InputAction::Paste("original".into())).await.unwrap();
        desktop.dispatch(InputAction::Invoke{action:"edit.external".into(),args:serde_json::Value::Null}).await.unwrap();
        let request=desktop.take_editor_request().unwrap();
        let concurrent=async {
            tokio::time::timeout(std::time::Duration::from_secs(5),async {
                while !temporary.path().join("ready").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            desktop.dispatch(InputAction::Paste(" newer".into())).await.unwrap();
            std::fs::write(temporary.path().join("release"),"release").unwrap();
        };
        let (edited,())=tokio::join!(terminal.edit(request.argv,request.text),concurrent);
        let error=desktop.apply_external_editor(request.target,edited.unwrap().unwrap()).unwrap_err();
        assert!(matches!(error,magumu_session_api::Error::InvalidTransition(_)));
        desktop.dispatch(InputAction::Invoke{action:"edit.external".into(),args:serde_json::Value::Null}).await.unwrap();
        assert_eq!(desktop.take_editor_request().unwrap().text,"original newer");
        desktop.dispatch(InputAction::Prepare{width:100,height:30}).await.unwrap();
        terminal.draw().await.unwrap();
        terminal.close().await.unwrap(); desktop.close().await.unwrap();
        client.shutdown().await.unwrap(); application.shutdown().await.unwrap();
        assert_eq!(application.executor().live_endpoints(),0);
    }).await;
}

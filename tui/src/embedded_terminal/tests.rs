use super::*;
#[tokio::test]
async fn core_component_input_paint_disable_and_close() {
    tokio::task::LocalSet::new()
        .run_until(core_scenario())
        .await;
}
async fn core_scenario() {
    use crate::components::{DesktopSession, desktop::InputAction};
    use composition_host::Application;
    use magumu_run_controller::{
        DemoModel, Journal, Model, Tools, start_in_application,
    };
    use magumu_session_api::*;
    use std::{collections::BTreeMap, rc::Rc};
    let app = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let desktop = DesktopSession::mount(&client, crate::Bindings::default())
        .await
        .unwrap();
    desktop
        .configure_terminal(Settings {
            enabled: true,
            argv: isolated_test_shell(),
            ..Default::default()
        })
        .await
        .unwrap();
    desktop
        .dispatch(InputAction::Invoke {
            action: "ui.terminal.open".into(),
            args: serde_json::Value::Null,
        })
        .await
        .unwrap();
    let state = desktop.state();
    let pid: i32 = {
        let ui = state.borrow();
        let id = focused(&ui).unwrap();
        ui.desktop
            .buffer(id)
            .unwrap()
            .title
            .split_whitespace()
            .last()
            .unwrap()
            .parse()
            .unwrap()
    };
    let token = marker();
    desktop
        .dispatch(InputAction::Paste(format!("printf '{token}\\n'\r")))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        desktop
            .dispatch(InputAction::Prepare {
                width: 110,
                height: 35,
            })
            .await
            .unwrap();
        if state
            .borrow()
            .embedded_terminal
            .screens
            .values()
            .any(|s| s.contents().contains(&token))
        {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 35))
            .unwrap();
    terminal
        .draw(|frame| crate::render(frame, &state.borrow()))
        .unwrap();
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .any(|c| !c.symbol().is_empty())
    );
    desktop
        .dispatch(InputAction::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('5'),
            crossterm::event::KeyModifiers::CONTROL,
        )))
        .await
        .unwrap();
    assert!(!state.borrow().embedded_terminal.capture);
    desktop
        .dispatch(InputAction::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Delete,
            crossterm::event::KeyModifiers::ALT,
        )))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    // SAFETY: pid is the test child; signal 0 only probes existence.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(
            Instant::now() < deadline,
            "close action: {}",
            state.borrow().message
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    desktop
        .configure_terminal(Settings::default())
        .await
        .unwrap();
    // SAFETY: same test child pid; signal 0 only probes existence.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
fn wait(session: &pty::Session, predicate: impl Fn(&vt100::Screen) -> bool) {
    let start = Instant::now();
    loop {
        let parser = session.screen.lock().unwrap();
        if predicate(parser.screen()) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "PTY screen: {}",
            parser.screen().contents()
        );
        drop(parser);
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn marker() -> String {
    format!(
        "m{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}
fn wait_child_pid(path: &std::path::Path, parent: u32) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let contents = std::fs::read_to_string(path).unwrap_or_default();
        if let Some(pid) = contents
            .strip_suffix('\n')
            .and_then(|text| text.parse::<i32>().ok())
            .filter(|pid| *pid > 1)
        {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .unwrap_or_default();
            let actual_parent = stat
                .split_once(") ")
                .and_then(|(_, tail)| tail.split_whitespace().nth(1))
                .and_then(|value| value.parse::<u32>().ok());
            let command = std::fs::read(format!("/proc/{pid}/cmdline"))
                .unwrap_or_default();
            if actual_parent == Some(parent) && command == b"sleep\x0060\x00" {
                return pid;
            }
        }
        assert!(
            Instant::now() < deadline,
            "waiting for complete sleep child identity in {}: {contents:?}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn shell_input_resize_interrupt_and_process_cleanup() {
    let (changed, _) = tokio::sync::watch::channel(0);
    let session = pty::Session::spawn(
        &[
            "/bin/sh".into(),
            "-c".into(),
            "stty -echo; exec /bin/sh -i".into(),
        ],
        24,
        80,
        100,
        changed,
    )
    .unwrap();
    let pid = session.pid();
    let token = marker();
    session
        .write(format!("printf '{}\\n'\r", token).into_bytes())
        .unwrap();
    wait(&session, |s| s.contents().contains(&token));
    session.resize(31, 97).unwrap();
    session.write(b"stty size\r".to_vec()).unwrap();
    wait(&session, |s| s.contents().contains("31 97"));
    let directory = tempfile::tempdir().unwrap();
    let foreground_file = directory.path().join("foreground");
    session
        .write(
            format!(
                "sh -c 'printf \"%s\\n\" $$ > \"{}\"; exec sleep 60'\r",
                foreground_file.display()
            )
            .into_bytes(),
        )
        .unwrap();
    wait_child_pid(&foreground_file, pid);
    session.write(vec![3]).unwrap();
    let resumed = marker();
    session
        .write(format!("printf '{}\\n'\r", resumed).into_bytes())
        .unwrap();
    wait(&session, |s| s.contents().contains(&resumed));
    let child_file = directory.path().join("child");
    session
        .write(
            format!("sleep 60 & echo $! > '{}'\r", child_file.display())
                .into_bytes(),
        )
        .unwrap();
    let child = wait_child_pid(&child_file, pid);
    drop(session);
    // SAFETY: pid is the test child; signal 0 only probes existence.
    assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let state = std::fs::read_to_string(format!("/proc/{child}/stat"));
        if state.as_ref().map_or(true, |stat| {
            stat.split_once(") ")
                .is_some_and(|(_, tail)| tail.starts_with('Z'))
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "child still running: {child}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn real_vim_alternate_screen_wide_color_and_paste() {
    assert!(
        std::process::Command::new("vim")
            .arg("--version")
            .output()
            .is_ok(),
        "vim required for real PTY acceptance"
    );
    let (changed, _) = tokio::sync::watch::channel(0);
    let session = pty::Session::spawn(
        &[
            "/bin/sh".into(),
            "-c".into(),
            "stty -echo; exec /bin/sh -i".into(),
        ],
        24,
        80,
        100,
        changed,
    )
    .unwrap();
    session.write(b"vim -Nu NONE -n\r".to_vec()).unwrap();
    wait(&session, |s| s.alternate_screen());
    let token = format!("{}中文", marker());
    session.write(format!("i{token}").into_bytes()).unwrap();
    wait(&session, |s| s.contents().contains(&token));
    session.resize(29, 91).unwrap();
    session.write(b"\x1b:q!\r".to_vec()).unwrap();
    wait(&session, |s| !s.alternate_screen());
    session
        .write(b"printf '\\033[31mCOLOR\\033[0m \\344\\270\\255\\n'\r".to_vec())
        .unwrap();
    wait(&session, |s| s.contents().contains("COLOR 中"));
}
#[test]
fn parsed_input_modes_and_clipboard_are_isolated() {
    let mut parser = vt100::Parser::new(24, 80, 10);
    parser.process(b"\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b]52;c;c2VjcmV0\x07");
    assert_eq!(
        input::paste("hello".into(), parser.screen()),
        b"\x1b[200~hello\x1b[201~"
    );
    let mouse = crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Down(
            crossterm::event::MouseButton::Left,
        ),
        column: 4,
        row: 3,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert_eq!(
        input::mouse(mouse, 4, 3, parser.screen()).unwrap(),
        b"\x1b[<0;5;4M"
    );
    assert!(!parser.screen().contents().contains("secret"));
}

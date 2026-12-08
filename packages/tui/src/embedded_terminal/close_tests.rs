//! Short lifecycle regressions use real PTYs and a shared core application.
use super::*;
use crate::{
    Bindings,
    components::{DesktopSession, desktop::InputAction},
    framework::*,
};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use std::{collections::BTreeMap, rc::Rc, time::Duration};

async fn fixture() -> (Application, Client, DesktopSession) {
    fixture_with_argv(isolated_test_shell()).await
}
pub(super) async fn fixture_with_argv(
    argv: Vec<String>,
) -> (Application, Client, DesktopSession) {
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
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    desktop
        .configure_terminal(Settings {
            enabled: true,
            argv,
            ..Default::default()
        })
        .await
        .unwrap();
    (app, client, desktop)
}
pub(super) async fn open(
    desktop: &DesktopSession,
) -> (WindowId, BufferId, i32) {
    desktop
        .dispatch(InputAction::Invoke {
            action: "ui.terminal.open".into(),
            args: serde_json::Value::Null,
        })
        .await
        .unwrap();
    let state = desktop.state();
    let ui = state.borrow();
    let window = ui.desktop.focused().unwrap();
    let id = ui.desktop.window(window).unwrap().buffer;
    let pid = ui
        .desktop
        .buffer(id)
        .unwrap()
        .title
        .split_whitespace()
        .last()
        .unwrap()
        .parse()
        .unwrap();
    (window, id, pid)
}
pub(super) fn alive(pid: i32) -> bool {
    // SAFETY: pid is the test child; signal 0 only probes existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test]
async fn terminal_capture_preserves_global_quit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let (app, client, desktop) = fixture().await;
                let (_, _, pid) = open(&desktop).await;
                let reply = desktop
                    .dispatch(InputAction::Key(
                        crossterm::event::KeyEvent::new(
                            crossterm::event::KeyCode::Char('d'),
                            crossterm::event::KeyModifiers::CONTROL,
                        ),
                    ))
                    .await
                    .unwrap();
                assert!(reply.quitting);
                desktop.close().await.unwrap();
                assert!(!alive(pid));
                client.shutdown().await.unwrap();
                app.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}
#[test]
fn device_query_backpressure_is_bounded_and_interruptible() {
    use std::{sync::atomic::Ordering, time::Instant};
    let directory = tempfile::tempdir().unwrap();
    let interrupted = directory.path().join("interrupt");
    let handshake = directory.path().join("handshake");
    let ready = directory.path().join("ready");
    let script = format!(
        concat!(
            "import os,signal,termios,tty,select,time\n",
            "tty.setraw(0)\n",
            "a=termios.tcgetattr(0)\n",
            "a[0]&=~(termios.IXON|termios.IXOFF)\n",
            "a[3]|=termios.ISIG\n",
            "a[3]&=~(termios.ECHO|termios.ICANON)\n",
            "termios.tcsetattr(0,termios.TCSANOW,a)\n",
            "def stop(*args):\n",
            " open({:?},'w').write('interrupted')\n",
            " os._exit(0)\n",
            "signal.signal(signal.SIGINT,stop)\n",
            "os.write(1,b'\\x1b[6n')\n",
            "response=b''\n",
            "deadline=time.monotonic()+2\n",
            "while not response.endswith(b'R'):\n",
            " if time.monotonic()>deadline: raise Exception('DSR handshake timeout')\n",
            " if select.select([0],[],[],0.1)[0]:\n",
            "  response+=os.read(0,128)\n",
            "open({:?},'wb').write(response)\n",
            "open({:?},'w').write('raw,noncanonical,ISIG,echo_off,flow_off')\n",
            "while True: os.write(1,b'\\x1b[6n'*4096)\n"
        ),
        interrupted.to_str().unwrap(),
        handshake.to_str().unwrap(),
        ready.to_str().unwrap()
    );
    let (changes, _) = tokio::sync::watch::channel(0);
    let session = pty::Session::spawn(
        &[
            "/usr/bin/python3".into(),
            "-I".into(),
            "-S".into(),
            "-c".into(),
            script,
        ],
        24,
        80,
        10,
        changes,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    while session.stats.read_pauses.load(Ordering::Relaxed) == 0 {
        assert!(
            Instant::now() < deadline,
            "query flood did not exercise backpressure: ready={}, handshake={:?}, peak={}, pauses={}",
            ready.exists(),
            std::fs::read(&handshake).ok(),
            session.stats.peak_pending.load(Ordering::Relaxed),
            session.stats.read_pauses.load(Ordering::Relaxed),
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read(&handshake).unwrap(), b"\x1b[1;1R");
    assert_eq!(
        std::fs::read_to_string(&ready).unwrap(),
        "raw,noncanonical,ISIG,echo_off,flow_off"
    );
    let peak = session.stats.peak_pending.load(Ordering::Relaxed);
    assert!(peak <= 266_240, "pending bytes {peak}");
    assert!(peak > 262_144, "must exercise high-water gate: {peak}");
    std::thread::sleep(Duration::from_millis(100));
    assert!(session.stats.peak_pending.load(Ordering::Relaxed) <= 266_240);
    session.write(vec![3]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !interrupted.exists() {
        assert!(
            Instant::now() < deadline,
            "guest ignored interrupt under reply pressure"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = session.pid();
    drop(session);
    assert!(!alive(pid as i32));
}
async fn reconcile(desktop: &DesktopSession) {
    super::reconcile_closed(&desktop.state()).await.unwrap();
}
#[tokio::test]
async fn last_view_close_switch_and_tab_lifecycle() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), lifecycle())
                .await
                .unwrap();
        })
        .await;
}
async fn lifecycle() {
    let (app, client, desktop) = fixture().await;
    let (window, buffer, pid) = open(&desktop).await;
    let state = desktop.state();
    let second = state.borrow_mut().split_focused(Axis::Horizontal).unwrap();
    state.borrow_mut().close_window(window).unwrap();
    reconcile(&desktop).await;
    assert!(alive(pid), "another view still references terminal");
    let other = state
        .borrow()
        .desktop
        .buffers()
        .find(|b| b.id != buffer)
        .unwrap()
        .id;
    state.borrow_mut().bind_window(second, other).unwrap();
    reconcile(&desktop).await;
    assert!(alive(pid), "switching content preserves session");
    state.borrow_mut().bind_window(second, buffer).unwrap();
    state.borrow_mut().close_window(second).unwrap();
    reconcile(&desktop).await;
    assert!(!alive(pid), "last close awaited actual process reap");
    let (window, _, pid) = open(&desktop).await;
    let tab = state.borrow().desktop.active_tab().unwrap();
    state.borrow_mut().desktop.close_tab(tab).unwrap();
    reconcile(&desktop).await;
    assert!(alive(pid), "layout close keeps the detached terminal alive");
    assert!(state.borrow().desktop.window(window).is_some());
    let tab = state.borrow_mut().desktop.create_tab("cleanup");
    state.borrow_mut().desktop.select_tab(tab).unwrap();
    state
        .borrow_mut()
        .desktop
        .attach_tab_window(tab, window)
        .unwrap();
    let inherited = state.borrow_mut().desktop.inherit_tab("shared").unwrap();
    state.borrow_mut().close_window(window).unwrap();
    reconcile(&desktop).await;
    assert!(!alive(pid), "global close awaits real process reap");
    assert!(state.borrow().desktop.tab(tab).unwrap().members.is_empty());
    assert!(
        state
            .borrow()
            .desktop
            .tab(inherited)
            .unwrap()
            .members
            .is_empty()
    );
    reconcile(&desktop).await;
    assert!(!alive(pid), "repeated reconciliation stays drained");
    let (_, _, pid) = open(&desktop).await;
    desktop
        .configure_terminal(Settings::default())
        .await
        .unwrap();
    assert!(!alive(pid), "disable waits for process cleanup");
    desktop
        .configure_terminal(Settings {
            enabled: true,
            argv: isolated_test_shell(),
            ..Default::default()
        })
        .await
        .unwrap();
    let (_, _, pid) = open(&desktop).await;
    desktop.close().await.unwrap();
    assert!(!alive(pid), "UI exit waits for process cleanup");
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}
#[tokio::test]
async fn blocking_cleanup_keeps_local_executor_responsive() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let (app, client, desktop) = fixture().await;
                let (_, _, pid) = open(&desktop).await;
                let state = desktop.state();
                let progress = Rc::new(std::cell::Cell::new(false));
                let observed = progress.clone();
                let pulse = tokio::task::spawn_local(async move {
                    tokio::task::yield_now().await;
                    // RefCell remains available while the process reaper runs.
                    state.borrow_mut().message = "cleanup observer".into();
                    observed.set(true);
                });
                desktop
                    .configure_terminal(Settings::default())
                    .await
                    .unwrap();
                pulse.await.unwrap();
                assert!(progress.get());
                assert!(!alive(pid));
                desktop.close().await.unwrap();
                client.shutdown().await.unwrap();
                app.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

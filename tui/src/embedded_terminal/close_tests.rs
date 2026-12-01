//! Short lifecycle regressions use real PTYs and a shared core application.
use super::*;
use crate::{
    Bindings,
    components::{DesktopSession, desktop::InputAction},
    framework::*,
};
use magumu_agent::*;
use std::{collections::BTreeMap, rc::Rc, time::Duration};

async fn fixture() -> (Application, Client, DesktopSession) {
    let app = Application::new();
    let client = start_in_application(
        app.clone(),
        Config::demo(),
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
            ..Default::default()
        })
        .await
        .unwrap();
    (app, client, desktop)
}
async fn open(desktop: &DesktopSession) -> (WindowId, BufferId, i32) {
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
fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}
#[test]
fn device_query_backpressure_is_bounded_and_interruptible() {
    use std::{sync::atomic::Ordering, time::Instant};
    let directory = tempfile::tempdir().unwrap();
    let interrupted = directory.path().join("interrupt");
    let script = format!(
        "import os,signal,termios\na=termios.tcgetattr(0)\na[3]&=~termios.ECHO\ntermios.tcsetattr(0,termios.TCSANOW,a)\ndef stop(*args):\n open({:?},'w').write('interrupted')\n os._exit(0)\nsignal.signal(signal.SIGINT,stop)\nwhile True: os.write(1,b'\\x1b[6n'*4096)\n",
        interrupted.to_str().unwrap()
    );
    let (changes, _) = tokio::sync::watch::channel(0);
    let session = pty::Session::spawn(
        &["python3".into(), "-c".into(), script],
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
            "query flood did not exercise backpressure"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let peak = session.stats.peak_pending.load(Ordering::Relaxed);
    assert!(peak <= 266_240, "pending bytes {peak}");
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
    let tab = state.borrow().desktop.window(window).unwrap().tab;
    state.borrow_mut().desktop.close_tab(tab).unwrap();
    reconcile(&desktop).await;
    assert!(!alive(pid), "tab close releases its last terminal view");
    // Recreate a page after the explicit Tab close.
    let tab = state.borrow_mut().desktop.create_tab("cleanup");
    state.borrow_mut().desktop.select_tab(tab).unwrap();
    let (_, _, pid) = open(&desktop).await;
    desktop
        .configure_terminal(Settings::default())
        .await
        .unwrap();
    assert!(!alive(pid), "disable waits for process cleanup");
    desktop
        .configure_terminal(Settings {
            enabled: true,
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

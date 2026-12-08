//! 真实shell握手后自然退出；只驱动生产心跳与Prepare，禁止输入促成回收。
use super::close_tests::{alive, fixture_with_argv, open};
use crate::components::{DesktopSession, desktop::InputAction};
use std::{path::Path, time::Duration};

async fn prepare(desktop: &DesktopSession) {
    desktop
        .dispatch(InputAction::Prepare {
            width: 110,
            height: 35,
        })
        .await
        .unwrap();
}

async fn wait_ready(desktop: &DesktopSession, token: &str) {
    loop {
        prepare(desktop).await;
        if desktop
            .state()
            .borrow()
            .embedded_terminal
            .screens
            .values()
            .all(|screen| screen.contents().contains(token))
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn argv(directory: &Path, token: &str, descendant: bool) -> Vec<String> {
    let mut argv = super::isolated_test_shell();
    argv.pop(); // 使用同样的隔离环境，换成指定主进程脚本。
    argv.extend([
        "-c".into(),
        concat!(
            "trap '' HUP; ",
            "if [ \"$3\" = yes ]; then ",
            "(trap '' HUP; while :; do sleep 1; done) & ",
            "printf '%s' $! > \"$1/child-$$\"; fi; ",
            "printf '%s\\n' \"$2\"; ",
            "while [ \"$(cat \"$1/release-$$\" 2>/dev/null)\" ",
            "!= \"$2\" ]; do sleep 0.02; done; exit 0"
        )
        .into(),
        "terminal-exit-test".into(),
        directory.display().to_string(),
        token.into(),
        if descendant { "yes" } else { "no" }.into(),
    ]);
    argv
}

#[tokio::test]
async fn natural_shell_exit_closes_without_input() {
    run(false, true).await;
}

#[tokio::test]
async fn main_exit_closes_while_descendant_holds_pty() {
    run(true, true).await;
}

#[tokio::test]
async fn prepare_reaps_exited_main_before_routing_input() {
    run(false, false).await;
}

async fn run(descendant: bool, heartbeat: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(15),
                scenario(descendant, heartbeat),
            )
            .await
            .unwrap();
        })
        .await;
}

async fn scenario(descendant: bool, heartbeat: bool) {
    let directory = tempfile::tempdir().unwrap();
    let token = format!(
        "exit-{}",
        directory.path().file_name().unwrap().to_string_lossy()
    );
    let (app, client, desktop) =
        fixture_with_argv(argv(directory.path(), &token, descendant)).await;
    let state = desktop.state();
    let original = state.borrow().desktop.focused().unwrap();
    let (other_window, other_buffer, other_pid) = open(&desktop).await;
    state.borrow_mut().desktop.focus(original).unwrap();
    let (window, buffer, pid) = open(&desktop).await;
    wait_ready(&desktop, &token).await;
    let child = descendant.then(|| {
        std::fs::read_to_string(directory.path().join(format!("child-{pid}")))
            .unwrap()
            .parse::<i32>()
            .unwrap()
    });
    assert!(alive(pid));
    if let Some(child) = child {
        assert!(alive(child));
    }
    // 文件令牌让shell自行退出；此后没有键盘、粘贴或强制关闭动作。
    std::fs::write(directory.path().join(format!("release-{pid}")), &token)
        .unwrap();
    while state.borrow().desktop.window(window).is_some() {
        if heartbeat {
            super::poll_exit(&state).await.unwrap();
        } else {
            prepare(&desktop).await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!alive(pid), "主进程已wait回收");
    #[cfg(target_os = "linux")]
    if let Some(child) = child {
        loop {
            let stat = std::fs::read_to_string(format!("/proc/{child}/stat"));
            if stat.is_err()
                || stat.unwrap().rsplit_once(") ").unwrap().1.starts_with('Z')
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    {
        let ui = state.borrow();
        assert!(ui.desktop.buffer(buffer).is_none());
        assert!(!ui.embedded_terminal.screens.contains_key(&buffer));
        assert_eq!(ui.desktop.focused(), Some(original));
        assert!(!ui.embedded_terminal.capture);
        assert!(ui.desktop.window(other_window).is_some());
        assert!(ui.embedded_terminal.screens.contains_key(&other_buffer));
        assert!(alive(other_pid), "其他会话仍运行");
    }
    prepare(&desktop).await;
    desktop
        .dispatch(InputAction::Paste("after-exit".into()))
        .await
        .unwrap();
    assert!(!state.borrow().message.contains("backpressure"));
    super::poll_exit(&state).await.unwrap();
    desktop.close().await.unwrap();
    assert!(!alive(other_pid));
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}

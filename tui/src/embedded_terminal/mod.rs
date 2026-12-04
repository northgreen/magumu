//! Optional guest terminal. PTY resources belong to the core-managed component.
mod input;
mod paint;
#[cfg(unix)]
mod pty;
#[cfg(not(unix))]
#[path = "unsupported.rs"]
mod pty;
mod replies;
mod service;
use serde::{Deserialize, Serialize};
pub(crate) use service::{TerminalServiceClient, install};

/// Interactive shell settings; enabling this explicitly grants
/// local process execution.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 启用受管交互终端；默认关闭。
    pub enabled: bool,
    /// 显式程序和参数，省略时使用 SHELL 或 /bin/sh。
    #[schemars(schema_with = "argv_schema")]
    pub argv: Vec<String>,
    /// 每个终端的最大回滚行数。
    #[schemars(range(max = 10000))]
    pub scrollback: usize,
    /// 并发终端会话上限。
    #[schemars(range(min = 1, max = 16))]
    pub max_sessions: usize,
}
/// 首项至少包含一个非 Rust whitespace 字符；所有参数均拒绝 NUL。
fn argv_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "array",
        "items": {"type": "string", "pattern": "^[^\\u0000]*$"},
        "allOf": [{"items": [{"pattern": concat!(
            "[^\\u0009-\\u000D\\u0020\\u0085\\u00A0\\u1680",
            "\\u2000-\\u200A\\u2028\\u2029\\u202F\\u205F\\u3000]"
        )}]}]
    })
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            argv: vec![],
            scrollback: 2000,
            max_sessions: 4,
        }
    }
}
impl Settings {
    /// 校验滚动上限、会话数、argv 空值与 NUL 字符。
    pub fn validate(&self) -> magumu_orchestration::Result<()> {
        if self.scrollback > 10000
            || !(1..=16).contains(&self.max_sessions)
            || self.argv.iter().any(|a| a.contains('\0'))
            || self.argv.first().is_some_and(|p| p.trim().is_empty())
        {
            return Err(magumu_orchestration::Error::Configuration(
                "invalid terminal limits or argv".into(),
            ));
        }
        Ok(())
    }
}
/// Owned native presentation cache.
/// Geometry and scroll offsets remain in Window.
#[derive(Default)]
pub(crate) struct View {
    pub client: Option<TerminalServiceClient>,
    pub screens:
        std::collections::BTreeMap<crate::framework::BufferId, vt100::Screen>,
    pub capture: bool,
}
pub(crate) fn focused(ui: &crate::Ui) -> Option<crate::framework::BufferId> {
    let window = ui.desktop.window(ui.desktop.focused()?)?;
    (ui.desktop.buffer(window.buffer)?.content.kind
        == crate::BufferKind::Terminal)
        .then_some(window.buffer)
}
pub(crate) async fn dispatch(
    ui: &std::rc::Rc<std::cell::RefCell<crate::Ui>>,
    action: crate::components::desktop::InputAction,
) -> magumu_orchestration::Result<bool> {
    let client = ui.borrow().embedded_terminal.client.clone();
    let Some(client) = client else {
        return Ok(false);
    };
    client
        .event(action)
        .await
        .map_err(|e| magumu_orchestration::Error::Protocol(e.to_string()))?
}
pub(crate) async fn action(
    ui: &std::rc::Rc<std::cell::RefCell<crate::Ui>>,
    action: &str,
) -> magumu_orchestration::Result<()> {
    let client =
        ui.borrow()
            .embedded_terminal
            .client
            .clone()
            .ok_or_else(|| {
                magumu_orchestration::Error::InvalidTransition(
                    "terminal disabled".into(),
                )
            })?;
    client
        .action(action.to_owned())
        .await
        .map_err(|e| magumu_orchestration::Error::Protocol(e.to_string()))?
}
pub(crate) use paint::draw;
/// 空闲心跳经受管接口观察退出，覆盖后代持有PTY且没有输出的情况。
pub(crate) async fn poll_exit(
    ui: &std::rc::Rc<std::cell::RefCell<crate::Ui>>,
) -> magumu_orchestration::Result<()> {
    if ui.borrow().embedded_terminal.screens.is_empty() {
        return Ok(());
    }
    reconcile_closed(ui).await
}
/// Await last-view process cleanup through the installed core capability.
pub(crate) async fn reconcile_closed(
    ui: &std::rc::Rc<std::cell::RefCell<crate::Ui>>,
) -> magumu_orchestration::Result<()> {
    let client = ui.borrow().embedded_terminal.client.clone();
    let Some(client) = client else {
        ui.borrow_mut().desktop.take_closed_buffer_views();
        return Ok(());
    };
    client
        .reap_closed()
        .await
        .map_err(|e| magumu_orchestration::Error::Protocol(e.to_string()))?
}
#[cfg(all(test, unix))]
mod close_tests;
#[cfg(all(test, unix))]
mod exit_tests;
#[cfg(all(test, unix))]
mod tests;

/// 测试客体清空继承环境，使用无用户启动配置的临时HOME路径。
#[cfg(all(test, unix))]
pub(crate) fn isolated_test_shell() -> Vec<String> {
    let home = tempfile::tempdir().unwrap();
    vec![
        "/usr/bin/env".into(),
        "-i".into(),
        "PATH=/usr/bin:/bin".into(),
        format!("HOME={}", home.path().display()),
        "TERM=xterm-256color".into(),
        "/bin/sh".into(),
        "-i".into(),
    ]
}

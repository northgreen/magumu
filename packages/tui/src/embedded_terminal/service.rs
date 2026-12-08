//! All guest input and process lifecycle calls run under a core component lease.
use super::{Settings, pty::Session};
use crate::{
    AppBuffer, BufferKind, Ui, components::desktop::InputAction,
    framework::BufferId,
};
use composition_compat::{
    Effect, GuestContext, LocalExecutor, Value, component_interface,
};
use magumu_session_api::{Error, Result};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
type Sessions = Rc<RefCell<BTreeMap<BufferId, Session>>>;
type Reaping = Rc<RefCell<tokio::task::JoinSet<Result<()>>>>;
#[derive(composition_host::Component)]
#[component(initialize = activate)]
pub(crate) struct TerminalService {
    #[input]
    settings: Settings,
    #[input]
    state: Rc<RefCell<Ui>>,
    #[input]
    changes: tokio::sync::watch::Sender<u64>,
    #[input]
    sessions: Sessions,
    #[input]
    reaping: Reaping,
}
#[component_interface(namespace = "ui", name = "guest_terminal", version = 1)]
impl TerminalService {
    pub async fn action(
        &self,
        action: String,
    ) -> composition_compat::Result<Result<()>> {
        let result = match action.as_str() {
            "ui.terminal.open" => self.open(),
            "ui.terminal.close" => self.close(),
            "ui.terminal.enter" => {
                self.state.borrow_mut().embedded_terminal.capture = true;
                Ok(())
            }
            "ui.terminal.escape" => {
                self.state.borrow_mut().embedded_terminal.capture = false;
                Ok(())
            }
            _ => Err(Error::InvalidArguments(
                "未知的终端操作，请检查动作名称".into(),
            )),
        };
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
        Ok(result)
    }
    pub async fn event(
        &self,
        event: InputAction,
    ) -> composition_compat::Result<Result<bool>> {
        if let Err(error) = self.reap_closed_sessions() {
            return Ok(Err(error));
        }
        Ok(self.route(event))
    }
    /// 合并主进程退出与最后引用关闭；切换Buffer沿原会话继续运行。
    pub async fn reap_closed(&self) -> composition_compat::Result<Result<()>> {
        let result = self.reap_closed_sessions();
        let drained = drain_reaping(&self.reaping).await;
        Ok(result.and(drained))
    }
}
impl TerminalService {
    fn open(&self) -> Result<()> {
        if self.sessions.borrow().len() >= self.settings.max_sessions {
            return Err(Error::InvalidTransition(
                "已达到终端会话数量上限，请先关闭部分终端窗口".into(),
            ));
        }
        let argv = if self.settings.argv.is_empty() {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())]
        } else {
            self.settings.argv.clone()
        };
        let session = Session::spawn(
            &argv,
            24,
            80,
            self.settings.scrollback,
            self.changes.clone(),
        )
        .map_err(io_error)?;
        let mut ui = self.state.borrow_mut();
        let tab = ui
            .desktop
            .active_tab()
            .ok_or_else(|| Error::InvalidTransition("no active tab".into()))?;
        let mut content = AppBuffer::extension();
        content.kind = BufferKind::Terminal;
        let id = ui
            .desktop
            .create_buffer(format!("Terminal {}", session.pid()), content);
        let window = match ui.desktop.add_tiled(tab, id, true) {
            Ok(window) => window,
            Err(e) => {
                let _ = ui.desktop.remove_buffer(id);
                return Err(ui_error(e));
            }
        };
        ui.desktop.focus(window).map_err(ui_error)?;
        ui.embedded_terminal.capture = true;
        ui.embedded_terminal
            .screens
            .insert(id, session.screen.lock().unwrap().screen().clone());
        self.sessions.borrow_mut().insert(id, session);
        Ok(())
    }
    fn close(&self) -> Result<()> {
        let id = super::focused(&self.state.borrow()).ok_or_else(|| {
            Error::InvalidTransition("focus a terminal first".into())
        })?;
        let session = self.sessions.borrow_mut().remove(&id);
        // Remove resources before fallible view manipulation, then await actual reap.
        let views = detach_views(&mut self.state.borrow_mut(), id);
        self.state.borrow_mut().notify(
            crate::notifications::Level::Debug,
            "正在关闭终端并回收内部进程…",
        );
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
        self.queue_reaping(session.into_iter().collect());
        views
    }
    fn reap_closed_sessions(&self) -> Result<()> {
        while let Some(result) = self.reaping.borrow_mut().try_join_next() {
            cleanup_result(result)?;
        }
        let mut ids = {
            let mut ui = self.state.borrow_mut();
            ui.desktop
                .take_closed_buffer_views()
                .into_iter()
                .filter(|id| !ui.desktop.has_buffer_view(*id))
                .collect::<Vec<_>>()
        };
        // try_wait只观察本组件拥有的主进程，与PTY输出或EOF无关。
        for (id, session) in self.sessions.borrow_mut().iter_mut() {
            if session.has_exited().map_err(io_error)? {
                ids.push(*id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|id| self.sessions.borrow().contains_key(id));
        let sessions = ids
            .iter()
            .filter_map(|id| self.sessions.borrow_mut().remove(id))
            .collect::<Vec<_>>();
        if sessions.is_empty() {
            return Ok(());
        }
        let mut first_error = None;
        {
            let mut ui = self.state.borrow_mut();
            let closing_focus =
                super::focused(&ui).is_some_and(|id| ids.contains(&id));
            ui.notify(
                crate::notifications::Level::Debug,
                "正在关闭终端并回收内部进程…",
            );
            for id in ids {
                if let Err(error) = detach_views(&mut ui, id) {
                    first_error.get_or_insert(error);
                }
            }
            if closing_focus && super::focused(&ui).is_none() {
                ui.embedded_terminal.capture = false;
            }
        }
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
        self.queue_reaping(sessions);
        first_error.map_or(Ok(()), Err)
    }
    fn queue_reaping(&self, sessions: Vec<Session>) {
        if sessions.is_empty() {
            return;
        }
        let changes = self.changes.clone();
        let state = self.state.clone();
        // The component's cleanup effect owns and drains this task set.
        self.reaping.borrow_mut().spawn_local(async move {
            let result = shutdown_sessions(sessions).await;
            let mut ui = state.borrow_mut();
            if ui.message == "正在关闭终端并回收内部进程…" {
                ui.notify(crate::notifications::Level::Info, "终端进程已结束");
            }
            changes.send_modify(|v| *v = v.wrapping_add(1));
            result
        });
    }
    fn route(&self, event: InputAction) -> Result<bool> {
        if let InputAction::Prepare { width, height } = event {
            self.prepare(width, height)?;
            return Ok(false);
        }
        let mut ui = self.state.borrow_mut();
        let Some(id) = super::focused(&ui) else {
            return Ok(false);
        };
        let window = ui.desktop.focused().unwrap();
        let sessions = self.sessions.borrow();
        let session = sessions.get(&id).ok_or_else(|| {
            Error::InvalidTransition("terminal session closed".into())
        })?;
        let parser = session.screen.lock().unwrap();
        let screen = parser.screen();
        let bytes = match event {
            InputAction::Key(key) if ui.embedded_terminal.capture => {
                let stroke = crate::keymap::key_name(key);
                // 宿主退出始终保留；Ctrl+C等其余输入继续交给客体。
                if ui.keymaps.config.global.iter().any(|binding| {
                    binding.keys == [stroke.clone()]
                        && binding.action.as_deref() == Some("ui.quit")
                }) {
                    return Ok(false);
                }
                let escape = ui.keymaps.config.global.iter().any(|b| {
                    b.keys == [stroke.clone()]
                        && b.action.as_deref() == Some("ui.terminal.escape")
                });
                if escape {
                    ui.embedded_terminal.capture = false;
                    return Ok(true);
                }
                if key.kind == crossterm::event::KeyEventKind::Release {
                    return Ok(true);
                }
                ui.desktop.viewport_mut(window).unwrap().scroll = 0;
                super::input::key(key, screen)
            }
            InputAction::Paste(text) if ui.embedded_terminal.capture => {
                Some(super::input::paste(text, screen))
            }
            InputAction::Mouse(mouse) => {
                let placement = ui
                    .desktop
                    .arrange(ui.last_area)
                    .into_iter()
                    .find(|p| p.window == window);
                let Some(placement) = placement else {
                    return Ok(false);
                };
                let rect = ui
                    .desktop
                    .window(window)
                    .unwrap()
                    .content_rect(placement.area);
                if !rect.contains((mouse.column, mouse.row).into()) {
                    return Ok(false);
                }
                let encoded = super::input::mouse(
                    mouse,
                    mouse.column - rect.x,
                    mouse.row - rect.y,
                    screen,
                );
                if encoded.is_none() {
                    use crossterm::event::MouseEventKind;
                    let max =
                        self.settings.scrollback.min(u16::MAX as usize) as u16;
                    let viewport = ui.desktop.viewport_mut(window).unwrap();
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            viewport.scroll =
                                viewport.scroll.saturating_add(3).min(max)
                        }
                        MouseEventKind::ScrollDown => {
                            viewport.scroll = viewport.scroll.saturating_sub(3)
                        }
                        _ => return Ok(false),
                    }
                }
                encoded
            }
            _ => return Ok(false),
        };
        if let Some(bytes) = bytes {
            session.write(bytes).map_err(io_error)?;
        }
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
        Ok(true)
    }
    fn prepare(&self, width: u16, height: u16) -> Result<()> {
        let mut ui = self.state.borrow_mut();
        let placements = ui
            .desktop
            .arrange(ratatui::layout::Rect::new(0, 0, width, height));
        let sessions = self.sessions.borrow();
        // One PTY has one grid. Focused view wins; other windows independently clip/scroll it.
        let focused = ui.desktop.focused();
        let mut sizes = BTreeMap::new();
        for placement in placements {
            let window = ui.desktop.window(placement.window).unwrap();
            if !sessions.contains_key(&window.buffer) {
                continue;
            }
            let rect = window.content_rect(placement.area);
            if rect.width == 0 || rect.height == 0 {
                continue;
            }
            if !sizes.contains_key(&window.buffer) || Some(window.id) == focused
            {
                sizes.insert(
                    window.buffer,
                    (rect.height.min(300), rect.width.min(500)),
                );
            }
        }
        for (id, session) in sessions.iter() {
            if let Some(&(rows, cols)) = sizes.get(id)
                && session.screen.lock().unwrap().screen().size()
                    != (rows, cols)
            {
                session.resize(rows, cols).map_err(io_error)?;
            }
            let screen = session.screen.lock().unwrap().screen().clone();
            ui.embedded_terminal.screens.insert(*id, screen);
        }
        Ok(())
    }
}
async fn activate(
    instance: TerminalService,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<TerminalService> {
    let sessions = instance.sessions.clone();
    let state = instance.state.clone();
    let reaping = instance.reaping.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let sessions = sessions.clone();
        let state = state.clone();
        let reaping = reaping.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| {
                    let sessions = sessions.clone();
                    let state = state.clone();
                    let reaping = reaping.clone();
                    Box::pin(async move {
                        let cleanup = cleanup_terminal(sessions, state).await;
                        let drained = drain_reaping(&reaping).await;
                        cleanup.and(drained).map_err(|error| {
                            composition_compat::Error::InvalidOperation(
                                error.to_string(),
                            )
                        })?;
                        Ok(())
                    })
                }),
            ))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    Ok(instance)
}
pub(crate) async fn install(
    app: &composition_host::Application,
    owner: &GuestContext,
    state: Rc<RefCell<Ui>>,
    changes: tokio::sync::watch::Sender<u64>,
    settings: Settings,
) -> composition_compat::Result<(
    composition_host::Scope,
    composition_host::InstalledComponent,
)> {
    let service = app
        .install_in::<TerminalService>(
            owner,
            TerminalServiceInputs {
                settings,
                state: state.clone(),
                changes,
                sessions: Rc::new(RefCell::new(BTreeMap::new())),
                reaping: Rc::new(RefCell::new(tokio::task::JoinSet::new())),
            },
        )
        .await?;
    let scope = app
        .scope_in(
            owner,
            "terminal.guest.input",
            vec!["ui.guest_terminal/v1".into()],
        )
        .await?;
    let client = TerminalServiceClient::new(
        scope.require("ui.guest_terminal/v1").await?,
        scope.context(),
    )?;
    state.borrow_mut().embedded_terminal.client = Some(client);
    Ok((scope, service))
}
fn io_error(e: std::io::Error) -> Error {
    Error::InvalidTransition(format!("terminal I/O: {e}"))
}
fn ui_error(e: crate::framework::FrameworkError) -> Error {
    Error::InvalidTransition(format!("terminal window: {e}"))
}
async fn cleanup_terminal(
    sessions: Sessions,
    state: Rc<RefCell<Ui>>,
) -> Result<()> {
    let resources = std::mem::take(&mut *sessions.borrow_mut());
    let mut first_error = None;
    {
        let mut ui = state.borrow_mut();
        for id in resources.keys() {
            if let Err(error) = detach_views(&mut ui, *id) {
                first_error.get_or_insert(error);
            }
        }
        ui.embedded_terminal = Default::default();
        ui.notify(
            crate::notifications::Level::Debug,
            "正在关闭终端并回收内部进程…",
        );
    }
    let shutdown = shutdown_sessions(resources.into_values().collect()).await;
    first_error.map_or(shutdown, Err)
}
fn detach_views(ui: &mut Ui, id: BufferId) -> Result<()> {
    ui.embedded_terminal.screens.remove(&id);
    // 最后视图关闭时框架可能已经移除了Buffer，回收须可重复执行。
    if ui.desktop.buffer(id).is_none() {
        return Ok(());
    }
    let released = ui.desktop.release_buffer_views(id).map_err(ui_error);
    let removed = if ui.desktop.buffer(id).is_some() {
        ui.desktop.remove_buffer(id).map(|_| ()).map_err(ui_error)
    } else {
        Ok(())
    };
    released.and(removed)
}
async fn shutdown_sessions(sessions: Vec<Session>) -> Result<()> {
    if sessions.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || drop(sessions))
        .await
        .map_err(|error| {
            Error::InvalidTransition(format!(
                "terminal cleanup worker: {error}"
            ))
        })
}
fn cleanup_result(
    result: std::result::Result<Result<()>, tokio::task::JoinError>,
) -> Result<()> {
    result.map_err(|error| {
        Error::InvalidTransition(format!("terminal cleanup task: {error}"))
    })?
}
async fn drain_reaping(reaping: &Reaping) -> Result<()> {
    // Keep ownership in the component even if this caller is cancelled.
    let mut first_error = None;
    while let Some(result) =
        std::future::poll_fn(|cx| reaping.borrow_mut().poll_join_next(cx)).await
    {
        if let Err(error) = cleanup_result(result) {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod reaping_tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_waiter_keeps_cleanup_owned_until_shutdown() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let tasks = Rc::new(RefCell::new(tokio::task::JoinSet::new()));
                let (release, blocked) = tokio::sync::oneshot::channel();
                tasks.borrow_mut().spawn_local(async move {
                    blocked.await.map_err(|_| Error::Cancelled)?;
                    Ok(())
                });
                let mut waiting = Box::pin(drain_reaping(&tasks));
                assert!(futures_util::poll!(&mut waiting).is_pending());
                drop(waiting);
                assert_eq!(tasks.borrow().len(), 1);
                release.send(()).unwrap();
                drain_reaping(&tasks).await.unwrap();
                assert!(tasks.borrow().is_empty());
            })
            .await;
    }
}

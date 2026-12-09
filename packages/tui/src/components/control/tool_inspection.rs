//! 异步工具检查：冻结原输入目标，独立等待，显式回收受管 Scope。
use super::*;
use crate::framework::{BufferId, WindowId};
use magumu_session_api::Result;
use magumu_session_api::components::tool_inspection::{
    INTERFACE, ToolInspectionServiceClient,
};
use magumu_session_api::tool_inspection::{
    ToolInspectionMode, ToolInspectionRequest,
};
use tokio_util::sync::CancellationToken;

pub(super) struct Target {
    window: WindowId,
    buffer: BufferId,
    revision: u64,
    sequence: u64,
    pub(super) agent: magumu_session_api::Id,
    pub(super) session: magumu_session_api::Id,
    agent_revision: u64,
}
impl Target {
    pub(super) fn capture(ui: &Ui, request: &CommandInput) -> Result<Self> {
        validate_input_target(ui, request)?;
        let window = WindowId(request.window.ok_or_else(stale)?);
        let buffer = BufferId(request.buffer.ok_or_else(stale)?);
        let agent = ui.agent().ok_or_else(stale)?;
        Ok(Self {
            window,
            buffer,
            revision: ui.desktop.buffer(buffer).ok_or_else(stale)?.revision,
            sequence: ui.snapshot.sequence,
            agent: agent.id,
            session: agent.session,
            agent_revision: agent.revision,
        })
    }
    pub(super) fn accepts(&self, ui: &Ui) -> bool {
        ui.desktop
            .window(self.window)
            .is_some_and(|w| w.buffer == self.buffer)
            && ui.desktop.buffer(self.buffer).is_some_and(|b| {
                b.revision == self.revision
                    && b.content.agent == Some(self.agent)
            })
            && ui.snapshot.agents.get(&self.agent).is_some_and(|agent| {
                agent.session == self.session
                    && agent.revision == self.agent_revision
            })
    }
    pub(super) fn accepts_report(
        &self,
        ui: &Ui,
        agent: u64,
        revision: u64,
    ) -> bool {
        self.accepts(ui)
            && agent == self.agent
            && revision >= self.sequence
            && revision >= ui.snapshot.sequence
    }
}
fn stale() -> Error {
    Error::InvalidTransition("工具检视目标或修订已变化，请重新查询".into())
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工具检视：{error}"))
}

pub(super) fn schedule(
    control: &Control,
    request: CommandInput,
) -> Result<InputReply> {
    let mode = match crate::commands::inspect_tools::parse(&request.text)? {
        crate::commands::inspect_tools::Mode::Enabled => {
            ToolInspectionMode::Enabled
        }
        crate::commands::inspect_tools::Mode::All => ToolInspectionMode::All,
    };
    let mut ui = control.state.borrow_mut();
    let target = Target::capture(&ui, &request)?;
    let cancel = CancellationToken::new();
    ui.help_lines(
        253,
        "INSPECT TOOLS · 正在读取工具目录…",
        vec![crate::scene::text::Line::from(
            "正在读取工具目录… · Esc取消",
        )],
    )?;
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let content = &mut ui.desktop.buffer_mut(buffer).unwrap().content;
    if let Some(previous) = content.inspection.take() {
        previous.cancel.cancel();
    }
    content.items.clear();
    content.inspection =
        Some(crate::tool_inspection::State::loading(cancel.clone()));
    let ticket = content.inspection.as_ref().unwrap().ticket.clone();
    let view = ui.desktop.viewport_mut(window).unwrap();
    view.follow = false;
    view.scroll = 0;
    let tasks = ui.action_directory.tasks.clone();
    let output = reply(&ui, None);
    drop(ui);
    let application = control.application.clone();
    let root = control.root.clone();
    let state = control.state.clone();
    let changes = control.changes.clone();
    let task = tokio::task::spawn_local(async move {
        let result = query(&application, &root, &cancel, &target, mode).await;
        if cancel.is_cancelled() {
            return;
        }
        let mut ui = state.borrow_mut();
        if !owns_loading(&ui, window, buffer, &ticket) {
            return;
        }
        if ui.desktop.focused() != Some(window) || !target.accepts(&ui) {
            failure(&mut ui, buffer, stale());
        } else {
            match result {
                Ok(catalog)
                    if target.accepts_report(
                        &ui,
                        catalog.agent,
                        catalog.revision,
                    ) =>
                {
                    crate::tool_inspection::publish(&mut ui, buffer, catalog);
                }
                Ok(_) => failure(&mut ui, buffer, stale()),
                Err(error) => failure(&mut ui, buffer, error),
            }
        }
        super::super::desktop::touch(&changes);
    });
    tasks
        .borrow_mut()
        .insert(format!("inspect.tools:{}", window.0), task);
    super::super::desktop::touch(&control.changes);
    Ok(output)
}
pub(super) fn owns_loading(
    ui: &Ui,
    window: WindowId,
    buffer: BufferId,
    ticket: &Rc<()>,
) -> bool {
    ui.desktop
        .window(window)
        .is_some_and(|view| view.buffer == buffer)
        && ui
            .desktop
            .buffer(buffer)
            .and_then(|buffer| buffer.content.inspection.as_ref())
            .is_some_and(|state| Rc::ptr_eq(&state.ticket, ticket))
}
fn failure(ui: &mut Ui, buffer: BufferId, error: Error) {
    let text = format!("工具检视失败：{error} · Esc关闭后重试");
    let _ = ui.desktop.update_buffer(buffer, |content| {
        if let Some(state) = content.inspection.as_mut() {
            state.failed = true;
        }
        content.lines = vec![crate::scene::text::Line::from(text.clone())];
        content.items.clear();
    });
    let windows = ui
        .desktop
        .windows()
        .filter(|w| w.buffer == buffer)
        .map(|w| w.id)
        .collect::<Vec<_>>();
    for window in windows {
        let _ = ui.desktop.decorate_window(
            window,
            Some("INSPECT TOOLS · 查询失败 · Esc关闭".into()),
            true,
        );
    }
    ui.notify(crate::notifications::Level::Error, text);
}
async fn query(
    application: &Application,
    root: &GuestContext,
    cancel: &CancellationToken,
    target: &Target,
    mode: ToolInspectionMode,
) -> Result<crate::tool_inspection::Catalog> {
    let scope = application
        .scope_in(root, "ui.inspect_tools", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(stale()),
        result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            let inspector = ToolInspectionServiceClient::new(
                object, scope.context()).map_err(bridge)?;
            inspector.inspect(ToolInspectionRequest {
                agent: target.agent, mode,
            }).await.map_err(bridge)?
        } => result,
    };
    let cleanup = scope.close().await.map_err(bridge);
    let report = result.and_then(|report| cleanup.map(|_| report))?;
    if report.session != target.session {
        return Err(stale());
    }
    tokio::task::spawn_blocking(move || crate::tool_inspection::catalog(report))
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?
}

#[cfg(test)]
mod tests;

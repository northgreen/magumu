//! 角色检查的受管异步读取；复用工具浮窗的目标与请求票据。
use super::tool_inspection::{Target, owns_loading};
use super::*;
use crate::framework::{BufferId, WindowId};
use magumu_session_api::Result;
use magumu_session_api::components::role_inspection::{
    INTERFACE, RoleInspectionServiceClient,
};
use magumu_session_api::components::tool_inspection::{
    INTERFACE as TOOLS, ToolInspectionServiceClient,
};
use magumu_session_api::role_inspection::{
    RoleInspectionMode, RoleInspectionRequest,
};
use magumu_session_api::tool_inspection::{
    ToolInspectionMode, ToolInspectionRequest,
};
use tokio_util::sync::CancellationToken;

fn stale() -> Error {
    Error::InvalidTransition("角色检视目标或修订已变化，请重新查询".into())
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("角色检视：{error}"))
}

pub(super) fn schedule(
    control: &Control,
    request: CommandInput,
) -> Result<InputReply> {
    let mode = match crate::commands::inspect_roles::parse(&request.text)? {
        crate::commands::inspect_roles::Mode::Current => {
            RoleInspectionMode::Current
        }
        crate::commands::inspect_roles::Mode::All => RoleInspectionMode::All,
    };
    let mut ui = control.state.borrow_mut();
    let target = Target::capture(&ui, &request)?;
    let cancel = CancellationToken::new();
    ui.help_lines(
        252,
        "INSPECT ROLES · 正在读取角色目录…",
        vec![crate::scene::text::Line::from(
            "正在读取角色目录… · Esc取消",
        )],
    )?;
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let content = &mut ui.desktop.buffer_mut(buffer).unwrap().content;
    if let Some(previous) = content.inspection.take() {
        previous.cancel.cancel();
    }
    content.items.clear();
    let mut loading = crate::tool_inspection::State::loading(cancel.clone());
    loading.heading = "INSPECT ROLES".into();
    let ticket = loading.ticket.clone();
    content.inspection = Some(loading);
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
    let mut updates = changes.subscribe();
    let task = tokio::task::spawn_local(async move {
        let reading = cancel.child_token();
        let lookup = query(&application, &root, &reading, &target, mode);
        tokio::pin!(lookup);
        let result = loop {
            tokio::select! {
                result = &mut lookup => break result,
                update = updates.changed() => {
                    let ui = state.borrow();
                    if update.is_err()
                        || ui.desktop.focused() != Some(window)
                        || !target.accepts(&ui)
                        || !owns_loading(&ui, window, buffer, &ticket)
                    {
                        reading.cancel();
                    }
                }
            }
        };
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
                    crate::tool_inspection::publish(&mut ui, buffer, catalog)
                }
                Ok(_) => failure(&mut ui, buffer, stale()),
                Err(error) => failure(&mut ui, buffer, error),
            }
        }
        super::super::desktop::touch(&changes);
    });
    tasks
        .borrow_mut()
        .insert(format!("inspect.roles:{}", window.0), task);
    super::super::desktop::touch(&control.changes);
    Ok(output)
}
fn failure(ui: &mut Ui, buffer: BufferId, error: Error) {
    let text = format!("角色检视失败：{error} · Esc关闭后重试");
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
        .collect::<Vec<WindowId>>();
    for window in windows {
        let _ = ui.desktop.decorate_window(
            window,
            Some("INSPECT ROLES · 查询失败 · Esc关闭".into()),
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
    mode: RoleInspectionMode,
) -> Result<crate::tool_inspection::Catalog> {
    // 获取阶段取消会丢弃 mount 等待，宿主的 ScopeLease 请求回收节点。
    let scope = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(stale()),
        scope = application.scope_in(
            root, "ui.inspect_roles", vec![INTERFACE.into(), TOOLS.into()],
        ) => scope.map_err(bridge)?,
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(stale()),
        result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            let inspector = RoleInspectionServiceClient::new(
                object, scope.context(),
            ).map_err(bridge)?;
            let roles = inspector.inspect(RoleInspectionRequest {
                agent: target.agent, mode,
            }).await.map_err(bridge)??;
            let object = scope.require(TOOLS).await.map_err(bridge)?;
            let tools = ToolInspectionServiceClient::new(
                object, scope.context(),
            ).map_err(bridge)?.inspect(ToolInspectionRequest {
                agent: target.agent, mode: ToolInspectionMode::All,
            }).await.map_err(bridge)??;
            if roles.session != target.session
                || tools.session != roles.session
                || roles.agent != tools.agent
                || roles.revision != tools.revision
            {
                return Err(stale());
            }
            Ok((roles, tools))
        } => result,
    };
    let cleanup = scope.close().await.map_err(bridge);
    let (roles, tools) = result.and_then(|value| cleanup.map(|_| value))?;
    tokio::task::spawn_blocking(move || {
        crate::role_inspection::catalog(roles, tools)
    })
    .await
    .map_err(|error| Error::Protocol(error.to_string()))?
}

#[cfg(test)]
mod tests;

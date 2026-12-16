//! 群提交在首次等待前冻结身份和内容，经原协调器受管入口确认。
use super::*;
use crate::components::bridge::{
    declare_refresh, refresh_client, refresh_requirements,
};
use magumu_session_api::control::{CoordinatorServiceClient, INTERFACE};
type FormTarget = (crate::framework::WindowId, crate::framework::BufferId, u64);
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("群受管调用失败：{error}"))
}

pub(crate) fn schedule(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &watch::Sender<u64>,
) -> magumu_session_api::Result<InputReply> {
    let (submission, command, form_target) = {
        let mut ui = state.borrow_mut();
        if ui.group_mode() == Some("group_form") {
            let command = ui.group_form_command()?;
            let target = ui
                .desktop
                .focused()
                .and_then(|w| ui.desktop.window(w))
                .and_then(|w| {
                    ui.desktop
                        .buffer(w.buffer)
                        .map(|b| (w.id, b.id, b.revision))
                });
            (None, command, target)
        } else {
            let submission = crate::groups::Submission::capture(&ui)?;
            let command = submission.command(&ui)?;
            (Some(submission), Some(command), None)
        }
    };
    let Some(command) = command else {
        return Ok(reply(&state.borrow(), None));
    };
    schedule_captured(
        application,
        root,
        state,
        changes,
        submission,
        command,
        form_target,
    )
}
pub(crate) fn schedule_command(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &watch::Sender<u64>,
    command: magumu_session_api::Command,
) -> magumu_session_api::Result<InputReply> {
    schedule_captured(application, root, state, changes, None, command, None)
}
fn schedule_captured(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &watch::Sender<u64>,
    submission: Option<crate::groups::Submission>,
    command: magumu_session_api::Command,
    form_target: Option<FormTarget>,
) -> magumu_session_api::Result<InputReply> {
    let directory = state.borrow().action_directory.clone();
    let key = format!("group.submit:{:?}", state.borrow().desktop.focused());
    if directory
        .tasks
        .borrow()
        .get(&key)
        .is_some_and(|task| !task.is_finished())
    {
        return Err(Error::InvalidTransition("群操作仍在提交中".into()));
    }
    state.borrow_mut().message = "群操作提交中…草稿保持可用".into();
    state.borrow_mut().refresh_groups();
    let application = application.clone();
    let root = root.clone();
    let target = state.clone();
    let notify = changes.clone();
    directory.tasks.borrow_mut().insert(
        key,
        tokio::task::spawn_local(async move {
            let result = run(
                &application,
                &root,
                &target,
                submission,
                command,
                form_target,
            )
            .await;
            if let Err(error) = result {
                target.borrow_mut().message =
                    format!("{error} · 草稿保留；Ctrl+r刷新修订后Enter重试");
            }
            target.borrow_mut().refresh_groups();
            super::super::desktop::touch(&notify);
        }),
    );
    super::super::desktop::touch(changes);
    Ok(reply(&state.borrow(), None))
}
async fn run(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    submission: Option<crate::groups::Submission>,
    command: magumu_session_api::Command,
    form_target: Option<FormTarget>,
) -> magumu_session_api::Result<()> {
    declare_refresh(application).map_err(bridge)?;
    let scope = application
        .scope_in_with_requirements(
            root,
            "ui.group.submit",
            refresh_requirements(),
        )
        .await
        .map_err(bridge)?;
    let result = async {
        let coordinator = scope.require(INTERFACE).await.map_err(bridge)?;
        let client =
            CoordinatorServiceClient::new(coordinator.clone(), scope.context())
                .map_err(bridge)?;
        let command = if let Some(submission) = &submission {
            submission.command(&state.borrow())?
        } else {
            command
        };
        let outcome = client.command(command).await.map_err(bridge)?;
        if outcome.is_ok()
            && let Some(submission) = &submission
        {
            submission.accepted(&mut state.borrow_mut());
        }
        let refreshed =
            match refresh_client(scope.context(), &coordinator).await {
                Ok(Some(refresh)) => refresh.refresh().await,
                Ok(None) => client.snapshot().await,
                Err(error) => Err(error),
            };
        if let Ok(Ok(snapshot)) = refreshed {
            state.borrow_mut().update(snapshot);
        }
        outcome?;
        let mut ui = state.borrow_mut();
        if let Some((window, buffer, revision)) = form_target
            && ui.desktop.focused() == Some(window)
            && ui
                .desktop
                .window(window)
                .is_some_and(|w| w.buffer == buffer)
            && ui
                .desktop
                .buffer(buffer)
                .is_some_and(|b| b.revision == revision)
        {
            ui.group_close_form()?;
        }
        ui.message = "群操作已确认".into();
        Ok(())
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}

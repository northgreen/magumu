//! 编辑器平台复制/粘贴：输入只排队，平台调用清理后复核原编辑目标。
use crate::{
    Ui,
    framework::{BufferId, WindowId},
};
use composition_compat::GuestContext;
use composition_host::Application;
use magumu_session_api::{Error, Result};
use std::{cell::RefCell, rc::Rc};

#[derive(PartialEq, Eq)]
struct Target {
    window: WindowId,
    buffer: BufferId,
    revision: u64,
    cursor: usize,
    selection: Option<std::ops::Range<usize>>,
    mode: crate::vim::Mode,
    text: String,
}

/// 取消等待者时保留平台任务，令其持有 core 租约直到 Scope 清理完成。
/// queued 同样由平台任务持有，收尾期间重复请求会得到明确错误。
pub(crate) fn schedule(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &tokio::sync::watch::Sender<u64>,
    read: bool,
) -> Result<super::super::desktop::InputReply> {
    let target = capture(&state.borrow())?;
    let directory = state.borrow().action_directory.clone();
    let key = format!("clipboard:{:?}", Some(target.window));
    if !directory.queued.borrow_mut().insert(key.clone()) {
        return Err(Error::InvalidTransition(
            "剪贴板动作仍在执行或收尾".into(),
        ));
    }
    let queued = Queued {
        directory: directory.clone(),
        key: key.clone(),
    };
    let app = app.clone();
    let root = root.clone();
    let text = target.text.clone();
    let action = if read { "edit.paste" } else { "edit.copy" };
    let failures = state.clone();
    let failure_changes = changes.clone();
    // 平台任务只持拥有型输入；等待者被 abort 后仍完成显式 close。
    let operation = tokio::task::spawn_local(async move {
        let _queued = queued;
        let result = transfer(&app, &root, read, text).await;
        // 等待者取消后仍观察平台与清理错误，反馈保持原类型和原因。
        if let Err(error) = &result {
            failures.borrow_mut().notify_action_failure(action, error);
            super::super::desktop::touch(&failure_changes);
            tracing::warn!(
                event = "clipboard_transfer_failed",
                error_kind = error.kind(),
                "剪贴板调用或清理失败"
            );
        }
        result
    });
    state.borrow_mut().notify(
        crate::notifications::Level::Debug,
        format!("动作运行中：{action}"),
    );
    let state = state.clone();
    let changes = changes.clone();
    let output = super::super::control::reply(&state.borrow(), None);
    let waiter = tokio::task::spawn_local(async move {
        let result = match operation.await {
            Ok(Ok(text)) => commit(&state, target, text),
            Ok(Err(_)) => return,
            Err(error) => Err(Error::Protocol(format!("剪贴板任务：{error}"))),
        };
        if let Err(error) = result {
            state.borrow_mut().notify_action_failure(action, &error);
        }
        super::super::desktop::touch(&changes);
    });
    let mut tasks = directory.tasks.borrow_mut();
    tasks.retain(|_, task| !task.is_finished());
    tasks.insert(key, waiter);
    Ok(output)
}

struct Queued {
    directory: super::super::action_registry::Directory,
    key: String,
}
impl Drop for Queued {
    fn drop(&mut self) {
        self.directory.queued.borrow_mut().remove(&self.key);
    }
}

/// 剪贴板取消优先于清空草稿，保留 Vim 选区及当前编辑内容。
pub(crate) fn cancel(state: &Rc<RefCell<Ui>>) -> bool {
    let ui = state.borrow();
    let key = format!("clipboard:{:?}", ui.desktop.focused());
    let tasks = ui.action_directory.tasks.borrow();
    let Some(task) = tasks.get(&key).filter(|task| !task.is_finished()) else {
        return false;
    };
    task.abort();
    true
}

#[cfg(test)]
pub(crate) async fn invoke(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    read: bool,
) -> Result<super::super::desktop::InputReply> {
    let target = capture(&state.borrow())?;
    let text = transfer(app, root, read, target.text.clone()).await?;
    commit(state, target, text)
}

async fn transfer(
    app: &Application,
    root: &GuestContext,
    read: bool,
    text: String,
) -> Result<Option<String>> {
    let scope = app
        .scope_in(
            root,
            "vim.clipboard",
            vec![super::super::clipboard::INTERFACE.into()],
        )
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope
            .require(super::super::clipboard::INTERFACE)
            .await
            .map_err(bridge)?;
        let client = super::super::clipboard::ClipboardClient::new(
            object,
            scope.context(),
        )
        .map_err(bridge)?;
        if read {
            client
                .read_text()
                .await
                .map_err(bridge)?
                .map(Some)
                .map_err(platform)
        } else {
            client
                .write_text(text)
                .await
                .map_err(bridge)?
                .map_err(platform)?;
            Ok(None)
        }
    }
    .await;
    let closed = scope.close().await.map_err(bridge);
    let text = result?;
    closed?;
    Ok(text)
}

fn commit(
    state: &Rc<RefCell<Ui>>,
    target: Target,
    pasted: Option<String>,
) -> Result<super::super::desktop::InputReply> {
    let mut ui = state.borrow_mut();
    if capture(&ui)? != target {
        return Err(Error::InvalidTransition(
            "剪贴板返回时编辑目标或选区已改变".into(),
        ));
    }
    if let Some(text) = pasted {
        crate::vim::paste(&mut ui, &text);
    } else {
        crate::vim::copied(&mut ui);
    }
    Ok(super::super::control::reply(&ui, None))
}

fn capture(ui: &Ui) -> Result<Target> {
    if !crate::vim::enabled(ui) {
        return Err(Error::InvalidTransition("当前窗口未启用Vim策略".into()));
    }
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let target = ui.desktop.buffer(buffer).unwrap();
    let editor = &target.content.pane.as_ref().unwrap().editor;
    let view = ui.vim_views.get(&(window, buffer));
    let selection = view.filter(|s| {
        matches!(
            s.mode,
            crate::vim::Mode::Visual | crate::vim::Mode::VisualLine
        )
    });
    if selection.is_some_and(|s| s.revision != target.revision) {
        return Err(Error::InvalidTransition("编辑选区修订已失效".into()));
    }
    let selection = selection.map(|s| s.selection(editor));
    let text = selection.as_ref().map_or_else(
        || editor.text.clone(),
        |range| editor.text[range.clone()].into(),
    );
    Ok(Target {
        window,
        buffer,
        revision: target.revision,
        cursor: editor.cursor,
        selection,
        mode: view.map_or(crate::vim::Mode::Normal, |s| s.mode),
        text,
    })
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("编辑剪贴板调用：{error}"))
}
fn platform(error: super::super::clipboard::ClipboardError) -> Error {
    Error::InvalidOutput(error.to_string())
}

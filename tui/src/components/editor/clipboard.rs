//! 编辑器显式平台复制/粘贴；core 调用后复核原窗口、字节光标和 Buffer 修订。
use crate::{
    Ui,
    framework::{BufferId, WindowId},
};
use composition_compat::GuestContext;
use magumu_orchestration::{Application, Error, Result};
use std::{cell::RefCell, rc::Rc};

pub(crate) async fn invoke(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    read: bool,
) -> Result<super::super::desktop::InputReply> {
    let (window, buffer, revision, cursor, text) = capture(&state.borrow())?;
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
        let pasted = if read {
            Some(
                client
                    .read_text()
                    .await
                    .map_err(bridge)?
                    .map_err(platform)?,
            )
        } else {
            client
                .write_text(text.clone())
                .await
                .map_err(bridge)?
                .map_err(platform)?;
            None
        };
        let mut ui = state.borrow_mut();
        let current = capture(&ui)?;
        if (current.0, current.1, current.2, current.3)
            != (window, buffer, revision, cursor)
        {
            return Err(Error::InvalidTransition(
                "剪贴板返回时编辑目标已改变".into(),
            ));
        }
        if !read && current.4 != text {
            return Err(Error::InvalidTransition(
                "复制返回时选区已改变".into(),
            ));
        }
        if let Some(text) = pasted {
            crate::vim::paste(&mut ui, &text);
        } else {
            crate::vim::copied(&mut ui);
        }
        Ok(super::super::control::reply(&ui, None))
    }
    .await;
    let closed = scope.close().await.map_err(bridge);
    match result {
        Err(error) => Err(error),
        Ok(reply) => {
            closed?;
            Ok(reply)
        }
    }
}
fn capture(ui: &Ui) -> Result<(WindowId, BufferId, u64, usize, String)> {
    if !crate::vim::enabled(ui) {
        return Err(Error::InvalidTransition("当前窗口未启用Vim策略".into()));
    }
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let target = ui.desktop.buffer(buffer).unwrap();
    let editor = &target.content.pane.as_ref().unwrap().editor;
    if ui.vim_views.get(&(window, buffer)).is_some_and(|s| {
        s.revision != target.revision
            && matches!(
                s.mode,
                crate::vim::Mode::Visual | crate::vim::Mode::VisualLine
            )
    }) {
        return Err(Error::InvalidTransition("编辑选区修订已失效".into()));
    }
    let text = ui
        .vim_views
        .get(&(window, buffer))
        .filter(|s| {
            matches!(
                s.mode,
                crate::vim::Mode::Visual | crate::vim::Mode::VisualLine
            )
        })
        .map_or_else(
            || editor.text.clone(),
            |s| editor.text[s.selection(editor)].into(),
        );
    Ok((window, buffer, target.revision, editor.cursor, text))
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("编辑剪贴板调用：{error}"))
}
fn platform(error: super::super::clipboard::ClipboardError) -> Error {
    Error::InvalidOutput(error.to_string())
}

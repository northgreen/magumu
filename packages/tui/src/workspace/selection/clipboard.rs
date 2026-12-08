//! 复制显式经core租约；异步返回只更新仍属于原选区的窗口。
use super::*;
use crate::components::clipboard::{ClipboardClient, INTERFACE};
use composition_compat::GuestContext;
use composition_host::Application;
use std::{cell::RefCell, rc::Rc};

pub(crate) async fn copy(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    source: bool,
) -> Result<()> {
    let (window, expected, text) = {
        let ui = state.borrow();
        let window = ui.desktop.focused().ok_or_else(missing)?;
        let selection =
            ui.desktop.window(window).unwrap().output_selection.clone();
        let text = if source {
            source_text(&ui, window)?
        } else {
            selected_text(&ui, window)?
        };
        (window, selection, text)
    };
    let scope = app
        .scope_in(root, "ui.output.copy", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client =
            ClipboardClient::new(object, scope.context()).map_err(bridge)?;
        if state
            .borrow()
            .desktop
            .window(window)
            .is_none_or(|view| view.output_selection != expected)
            || !valid(&state.borrow(), window)
        {
            return Err(missing());
        }
        client
            .write_text(text)
            .await
            .map_err(bridge)?
            .map_err(|error| Error::InvalidTransition(error.to_string()))
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result?;
    cleanup?;
    let mut ui = state.borrow_mut();
    if ui
        .desktop
        .window(window)
        .is_some_and(|view| view.output_selection == expected)
    {
        ui.notify(
            crate::notifications::Level::Info,
            if source {
                "已复制源码"
            } else {
                "已复制阅读文本"
            },
        );
    }
    Ok(())
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("文本复制：{error}"))
}

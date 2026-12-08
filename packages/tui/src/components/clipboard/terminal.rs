//! OSC52仅经真实Terminal受管接口输出；服务缺失与IO错误保持领域失败。
use super::*;
impl Clipboard {
    pub(super) async fn write_terminal(
        &self,
        text: String,
    ) -> Result<(), ClipboardError> {
        let interface = crate::components::terminal::INTERFACE;
        let scope = self
            .application
            .scope_in(&self.root, "ui.clipboard.osc52", vec![interface.into()])
            .await
            .map_err(failure)?;
        let result = async {
            let object = scope.require(interface).await.map_err(failure)?;
            let client =
                crate::components::terminal::TerminalServiceClient::new(
                    object,
                    scope.context(),
                )
                .map_err(failure)?;
            client
                .write_clipboard(text)
                .await
                .map_err(failure)?
                .map_err(ClipboardError::BackendFailed)
        }
        .await;
        let cleanup = scope.close().await.map_err(failure);
        result?;
        cleanup
    }
}
fn failure(error: impl std::fmt::Display) -> ClipboardError {
    ClipboardError::BackendFailed(error.to_string())
}
/// 原生终端选择开关仍经过统一动作及受管Terminal调用。
pub(crate) async fn toggle(
    app: &composition_host::Application,
    root: &GuestContext,
    state: &std::rc::Rc<std::cell::RefCell<crate::Ui>>,
) -> magumu_session_api::Result<()> {
    let bridge = |error: composition_compat::Error| {
        magumu_session_api::Error::Protocol(format!("终端鼠标模式：{error}"))
    };
    let interface = crate::components::terminal::INTERFACE;
    let scope = app
        .scope_in(root, "ui.mouse.toggle", vec![interface.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(interface).await?;
        let client = crate::components::terminal::TerminalServiceClient::new(
            object,
            scope.context(),
        )?;
        client.toggle_mouse().await
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    let enabled = result.map_err(bridge)?;
    cleanup?;
    state.borrow_mut().notify(
        crate::notifications::Level::Info,
        if enabled {
            "应用鼠标选择已启用；Shift拖动交给终端"
        } else {
            "终端原生选择已启用；Alt+m恢复应用鼠标"
        },
    );
    Ok(())
}
/// 固定OSC52选择器与base64字母表，正文控制符永远处于编码载荷内。
pub(crate) fn sequence(text: &str) -> Result<String, ClipboardError> {
    use base64::Engine;
    if text.len() > 65_536 {
        return Err(ClipboardError::TooLarge);
    }
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    Ok(format!("\x1b]52;c;{encoded}\x07"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn osc52_encodes_control_characters_and_obeys_byte_budget() {
        let text = "中文👩‍💻\n\x1b]52;c;evil\x07";
        let encoded = sequence(text).unwrap();
        assert_eq!(encoded.matches('\x1b').count(), 1);
        assert_eq!(encoded.matches('\x07').count(), 1);
        let payload = encoded
            .strip_prefix("\x1b]52;c;")
            .unwrap()
            .strip_suffix('\x07')
            .unwrap();
        use base64::Engine;
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(payload)
                .unwrap(),
            text.as_bytes()
        );
        assert!(sequence(&"a".repeat(65_536)).is_ok());
        assert_eq!(
            sequence(&"a".repeat(65_537)),
            Err(ClipboardError::TooLarge)
        );
    }
}

//! 延迟剪贴板经真实core租约返回，旧revision必须拒绝；无平台程序依赖。
use super::clipboard::invoke;
use composition_compat::component_interface;
use magumu_agent::Application;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::Notify;

#[derive(composition_host::Component)]
struct DelayedClipboard {
    #[input]
    started: Rc<Notify>,
    #[input]
    release: Rc<Notify>,
}
#[component_interface(namespace = "ui", name = "clipboard", version = 1)]
impl DelayedClipboard {
    pub async fn write_text(
        &self,
        _text: String,
    ) -> composition_compat::Result<
        Result<(), crate::components::clipboard::ClipboardError>,
    > {
        Ok(Ok(()))
    }
    pub async fn read_text(
        &self,
    ) -> composition_compat::Result<
        Result<String, crate::components::clipboard::ClipboardError>,
    > {
        self.started.notify_one();
        self.release.notified().await;
        Ok(Ok("late-paste".into()))
    }
}
#[tokio::test]
async fn delayed_platform_paste_rejects_new_draft_revision() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let started = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            app.install::<DelayedClipboard>(DelayedClipboardInputs {
                started: started.clone(),
                release: release.clone(),
            })
            .await
            .unwrap();
            let root = app
                .scope(
                    "clipboard-test",
                    vec![crate::components::clipboard::INTERFACE.into()],
                )
                .await
                .unwrap();
            let mut ui = crate::Ui::empty(Default::default());
            let mut content = crate::AppBuffer::extension();
            content.kind = crate::BufferKind::Editor;
            content.pane = Some(Default::default());
            let buffer = ui.desktop.create_buffer("draft", content);
            let tab = ui.desktop.create_tab("draft");
            let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
            ui.desktop.select_tab(tab).unwrap();
            ui.focus_window(window).unwrap();
            ui.configure_keymap(
                serde_json::from_value(serde_json::json!({
                    "modes":{"edit":{"extends":["vim"]}}
                }))
                .unwrap(),
            )
            .unwrap();
            let state = Rc::new(RefCell::new(ui));
            let context = root.context();
            let operation = invoke(&app, &context, &state, true);
            let edit = async {
                started.notified().await;
                state.borrow_mut().insert_text("new draft");
                release.notify_one();
            };
            let (result, ()) = tokio::join!(operation, edit);
            assert!(matches!(
                result,
                Err(magumu_agent::Error::InvalidTransition(_))
            ));
            assert_eq!(state.borrow_mut().pane().editor.text, "new draft");
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

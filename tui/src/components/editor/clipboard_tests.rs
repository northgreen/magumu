//! 延迟剪贴板经真实core租约返回，旧revision必须拒绝；无平台程序依赖。
use super::clipboard::invoke;
use composition_compat::component_interface;
use magumu_orchestration::Application;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::Notify;

fn visual_draft() -> crate::Ui {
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
    ui.insert_text("原文👩‍💻");
    crate::key_action(&mut ui, crate::keymap::parse_key("v").unwrap()).unwrap();
    ui
}

#[tokio::test]
async fn clipboard_read_and_write_failure_preserve_draft_and_visual_mode() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            app.install::<DelayedClipboard>(DelayedClipboardInputs {
                started: Rc::new(Notify::new()),
                release: Rc::new(Notify::new()),
                failed: true,
            })
            .await
            .unwrap();
            let root = app
                .scope(
                    "failure-test",
                    vec![crate::components::clipboard::INTERFACE.into()],
                )
                .await
                .unwrap();
            for read in [false, true] {
                let state = Rc::new(RefCell::new(visual_draft()));
                let before = state.borrow_mut().pane().editor.text.clone();
                let result = invoke(&app, &root.context(), &state, read).await;
                assert!(
                    matches!(result, Err(magumu_orchestration::Error::InvalidOutput(ref message))
                if message.contains("BackendFailed"))
                );
                assert_eq!(state.borrow_mut().pane().editor.text, before);
                assert_eq!(crate::vim::status(&state.borrow()).trim(), "VISUAL");
            }
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[derive(composition_host::Component)]
struct DelayedClipboard {
    #[input]
    started: Rc<Notify>,
    #[input]
    release: Rc<Notify>,
    #[input]
    failed: bool,
}
#[component_interface(namespace = "ui", name = "clipboard", version = 1)]
impl DelayedClipboard {
    pub async fn write_text(
        &self,
        _text: String,
    ) -> composition_compat::Result<
        Result<(), crate::components::clipboard::ClipboardError>,
    > {
        Ok(if self.failed {
            Err(crate::components::clipboard::ClipboardError::BackendFailed(
                "test".into(),
            ))
        } else {
            Ok(())
        })
    }
    pub async fn read_text(
        &self,
    ) -> composition_compat::Result<
        Result<String, crate::components::clipboard::ClipboardError>,
    > {
        if self.failed {
            return Ok(Err(
                crate::components::clipboard::ClipboardError::BackendFailed(
                    "test".into(),
                ),
            ));
        }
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
            app.start().await.unwrap();
            let started = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            app.install::<DelayedClipboard>(DelayedClipboardInputs {
                started: started.clone(),
                release: release.clone(),
                failed: false,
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
                Err(magumu_orchestration::Error::InvalidTransition(_))
            ));
            assert_eq!(state.borrow_mut().pane().editor.text, "new draft");
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

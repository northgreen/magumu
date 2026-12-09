//! 真实受管服务延迟期间允许关闭浮窗，并等待 Scope 回收。
use super::*;
use composition_compat::component_interface;
use magumu_session_api::tool_inspection::ToolInspection;

#[derive(Default)]
struct Gate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[derive(composition_host::Component)]
struct DelayedInspection {
    #[input]
    gate: Rc<Gate>,
}
#[component_interface(
    namespace = "agent",
    name = "tool_inspection",
    version = 1
)]
impl DelayedInspection {
    pub async fn inspect(
        &self,
        _caller: GuestContext,
        _input: ToolInspectionRequest,
    ) -> composition_compat::Result<Result<ToolInspection>> {
        self.gate.entered.notify_one();
        self.gate.release.notified().await;
        Ok(Err(Error::InvalidArguments("本地延迟检查错误".into())))
    }
}

#[tokio::test]
async fn loading_handles_close_and_reports_service_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for scenario in ["close", "error", "focus"] {
                let app = Application::new();
                app.start().await.unwrap();
                let gate = Rc::new(Gate::default());
                app.install::<DelayedInspection>(DelayedInspectionInputs {
                    gate: gate.clone(),
                })
                .await
                .unwrap();
                let root =
                    app.scope_root("tools-ui-test", vec![]).await.unwrap();
                let (ui, request) = fixture();
                let origin = WindowId(request.window.unwrap());
                let state = Rc::new(RefCell::new(ui));
                let (changes, _) = watch::channel(0);
                let control = Control {
                    application: app.clone(),
                    root: root.context(),
                    code_owner: root.context().core_owner(),
                    state: state.clone(),
                    changes,
                };
                schedule(&control, request).unwrap();
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    gate.entered.notified(),
                )
                .await
                .unwrap();
                let (window, task) = {
                    let mut ui = state.borrow_mut();
                    let window = ui.desktop.focused().unwrap();
                    assert!(crate::tool_inspection::focused(&ui));
                    assert!(
                        ui.desktop
                            .buffer(ui.desktop.window(window).unwrap().buffer)
                            .unwrap()
                            .content
                            .text()
                            .contains("正在读取")
                    );
                    crate::tool_inspection::action(
                        &mut ui,
                        "buffers.insert",
                        &serde_json::json!({"text":"fs.read"}),
                    )
                    .unwrap();
                    if scenario == "close" {
                        ui.close_window(window).unwrap();
                    } else if scenario == "focus" {
                        ui.desktop.focus(origin).unwrap();
                    }
                    let task = ui
                        .action_directory
                        .tasks
                        .borrow_mut()
                        .remove(&format!("inspect.tools:{}", window.0))
                        .unwrap();
                    (window, task)
                };
                gate.release.notify_one();
                tokio::time::timeout(std::time::Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap();
                if scenario == "close" {
                    assert!(state.borrow().desktop.window(window).is_none());
                } else {
                    let ui = state.borrow();
                    let buffer = ui.desktop.window(window).unwrap().buffer;
                    let expected = if scenario == "focus" {
                        assert_eq!(ui.desktop.focused(), Some(origin));
                        "工具检视目标或修订已变化"
                    } else {
                        "本地延迟检查错误"
                    };
                    assert!(
                        ui.desktop
                            .buffer(buffer)
                            .unwrap()
                            .content
                            .text()
                            .contains(expected)
                    );
                    assert!(
                        !ui.desktop
                            .buffer(buffer)
                            .unwrap()
                            .content
                            .text()
                            .contains("正在读取")
                    );
                }
                root.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }
        })
        .await;
}

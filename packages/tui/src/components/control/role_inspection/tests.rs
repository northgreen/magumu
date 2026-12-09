//! 延迟服务期间的浮窗关闭、失焦取消、票据和修订检查。
use super::*;
use composition_compat::component_interface;
use magumu_session_api::role_inspection::RoleInspection;

#[path = "acquisition_tests.rs"]
mod acquisition_tests;

fn fixture() -> (Ui, CommandInput) {
    let mut snapshot = magumu_session_api::Snapshot::default();
    snapshot.agents.insert(
        1,
        magumu_session_api::Agent {
            backend: None,
            id: 1,
            name: "inspect".into(),
            role: "reader".into(),
            model: "local".into(),
            workspace: std::env::temp_dir(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 3,
            enabled: true,
        },
    );
    let ui = Ui::new(snapshot);
    let window = ui.desktop.focused().unwrap();
    let request = CommandInput {
        buffer: Some(ui.desktop.window(window).unwrap().buffer.0),
        window: Some(window.0),
        agent: Some(1),
        text: "/inspect roles".into(),
    };
    (ui, request)
}
#[derive(Default)]
struct Gate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    finished: tokio::sync::Notify,
}
#[derive(composition_host::Component)]
struct DelayedInspection {
    #[input]
    gate: Rc<Gate>,
}
#[component_interface(
    namespace = "agent",
    name = "role_inspection",
    version = 1
)]
impl DelayedInspection {
    pub async fn inspect(
        &self,
        _caller: GuestContext,
        _input: RoleInspectionRequest,
    ) -> composition_compat::Result<Result<RoleInspection>> {
        self.gate.entered.notify_one();
        self.gate.release.notified().await;
        self.gate.finished.notify_one();
        Ok(Err(Error::InvalidArguments("本地角色延迟检查错误".into())))
    }
}

#[derive(composition_host::Component)]
struct UnusedToolInspection {}

#[component_interface(
    namespace = "agent",
    name = "tool_inspection",
    version = 1
)]
impl UnusedToolInspection {
    pub async fn inspect(
        &self,
        _caller: GuestContext,
        _input: ToolInspectionRequest,
    ) -> composition_compat::Result<
        Result<magumu_session_api::tool_inspection::ToolInspection>,
    > {
        panic!("角色查询先返回错误，此夹具仅提供工具目录依赖就绪状态")
    }
}

#[tokio::test]
async fn delayed_query_handles_close_focus_revision_replacement_and_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for scenario in ["close", "error", "focus", "revision", "replace"] {
                let app = Application::new();
                app.start().await.unwrap();
                let gate = Rc::new(Gate::default());
                app.install::<DelayedInspection>(DelayedInspectionInputs {
                    gate: gate.clone(),
                })
                .await
                .unwrap();
                app.install::<UnusedToolInspection>(
                    UnusedToolInspectionInputs {},
                )
                .await
                .unwrap();
                assert!(app.provider(INTERFACE).await.unwrap().is_some());
                assert!(app.provider(TOOLS).await.unwrap().is_some());
                let root =
                    app.scope_root("roles-ui-test", vec![]).await.unwrap();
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
                    let buffer = ui.desktop.window(window).unwrap().buffer;
                    assert!(crate::tool_inspection::focused(&ui));
                    assert!(
                        ui.desktop
                            .buffer(buffer)
                            .unwrap()
                            .content
                            .text()
                            .contains("正在读取角色目录")
                    );
                    crate::tool_inspection::action(
                        &mut ui,
                        "buffers.insert",
                        &serde_json::json!({"text":"Object"}),
                    )
                    .unwrap();
                    match scenario {
                        "close" => ui.close_window(window).unwrap(),
                        "focus" => ui.desktop.focus(origin).unwrap(),
                        "revision" => {
                            ui.snapshot.agents.get_mut(&1).unwrap().revision +=
                                1;
                        }
                        "replace" => {
                            let content = &mut ui
                                .desktop
                                .buffer_mut(buffer)
                                .unwrap()
                                .content;
                            let mut loading =
                                crate::tool_inspection::State::loading(
                                    CancellationToken::new(),
                                );
                            loading.heading = "INSPECT ROLES".into();
                            content.inspection = Some(loading);
                            content.lines =
                                vec![crate::scene::text::Line::from(
                                    "最新请求等待中",
                                )];
                        }
                        _ => {}
                    }
                    let task = ui
                        .action_directory
                        .tasks
                        .borrow_mut()
                        .remove(&format!("inspect.roles:{}", window.0))
                        .unwrap();
                    (window, task)
                };
                super::super::super::desktop::touch(&control.changes);
                // 受管关闭排空已接受的服务调用，先放行并确认服务完成。
                gate.release.notify_one();
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    gate.finished.notified(),
                )
                .await
                .expect("已接受的角色服务调用应完成");
                tokio::time::timeout(std::time::Duration::from_secs(2), task)
                    .await
                    .expect(scenario)
                    .unwrap();
                if scenario == "close" {
                    assert!(state.borrow().desktop.window(window).is_none());
                } else {
                    let ui = state.borrow();
                    let buffer = ui.desktop.window(window).unwrap().buffer;
                    let expected = match scenario {
                        "error" => "本地角色延迟检查错误",
                        "replace" => "最新请求等待中",
                        _ => "角色检视目标或修订已变化",
                    };
                    assert!(
                        ui.desktop
                            .buffer(buffer)
                            .unwrap()
                            .content
                            .text()
                            .contains(expected)
                    );
                    if scenario == "focus" {
                        assert_eq!(ui.desktop.focused(), Some(origin));
                    }
                }
                root.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }
        })
        .await;
}

#[tokio::test]
async fn cancelled_and_failed_queries_release_scopes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let root =
                app.scope_root("roles-scope-test", vec![]).await.unwrap();
            let (ui, request) = fixture();
            let target = Target::capture(&ui, &request).unwrap();
            for cancelled in [true, false] {
                let cancel = CancellationToken::new();
                if cancelled {
                    cancel.cancel();
                }
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    query(
                        &app,
                        &root.context(),
                        &cancel,
                        &target,
                        RoleInspectionMode::Current,
                    ),
                )
                .await
                .unwrap();
                assert!(result.is_err());
            }
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

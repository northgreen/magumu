//! 依赖尚未激活时取消查询，观察获取任务退出及真实节点回收。
use super::*;

#[tokio::test]
async fn acquiring_scope_cancels_on_close_focus_and_replacement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for scenario in ["close", "focus", "replace"] {
                let app = Application::new();
                app.start().await.unwrap();
                // 仅声明合同，故意保留服务缺席，使 Scope 等待依赖。
                app.interfaces().declare_contract(
                    magumu_session_api::components::role_inspection::contract(),
                ).unwrap();
                app.interfaces().declare_contract(
                    magumu_session_api::components::tool_inspection::contract(),
                ).unwrap();
                let root =
                    app.scope_root("roles-acquire-test", vec![]).await.unwrap();
                let baseline = app.status().await.unwrap().fibers.len();
                let endpoints = app.executor().live_endpoints();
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
                let id = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    async {
                        loop {
                            let snapshot = app.status().await.unwrap();
                            if let Some(node) = snapshot
                                .fibers
                                .iter()
                                .find(|node| node.name == "ui.inspect_roles")
                            {
                                return node.id;
                            }
                            tokio::task::yield_now().await;
                        }
                    },
                )
                .await
                .expect("应进入真实 Scope 依赖等待");
                tokio::task::yield_now().await;
                let (window, task) = {
                    let mut ui = state.borrow_mut();
                    let window = ui.desktop.focused().unwrap();
                    let buffer = ui.desktop.window(window).unwrap().buffer;
                    match scenario {
                        "close" => ui.close_window(window).unwrap(),
                        "focus" => ui.desktop.focus(origin).unwrap(),
                        "replace" => {
                            let content = &mut ui
                                .desktop
                                .buffer_mut(buffer)
                                .unwrap()
                                .content;
                            content.inspection =
                                Some(crate::tool_inspection::State::loading(
                                    CancellationToken::new(),
                                ));
                            content.lines =
                                vec![crate::scene::text::Line::from(
                                    "最新请求",
                                )];
                        }
                        _ => unreachable!(),
                    }
                    let task = ui
                        .action_directory
                        .tasks
                        .borrow_mut()
                        .remove(&format!("inspect.roles:{}", window.0))
                        .unwrap();
                    (window, task)
                };
                super::super::super::super::desktop::touch(&control.changes);
                tokio::time::timeout(std::time::Duration::from_secs(2), task)
                    .await
                    .expect("Scope 获取等待应及时取消")
                    .unwrap();
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    async {
                        loop {
                            let snapshot = app.status().await.unwrap();
                            if snapshot.get(id).is_none() {
                                assert_eq!(snapshot.fibers.len(), baseline);
                                return;
                            }
                            tokio::task::yield_now().await;
                        }
                    },
                )
                .await
                .expect("取消的 Scope 节点应被回收");
                assert_eq!(app.executor().live_endpoints(), endpoints);
                {
                    let ui = state.borrow();
                    if scenario == "close" {
                        assert!(ui.desktop.window(window).is_none());
                    } else {
                        let buffer = ui.desktop.window(window).unwrap().buffer;
                        let text =
                            ui.desktop.buffer(buffer).unwrap().content.text();
                        if scenario == "focus" {
                            assert_eq!(ui.desktop.focused(), Some(origin));
                            assert!(text.contains("角色检视目标或修订已变化"));
                        } else {
                            assert!(text.contains("最新请求"));
                        }
                    }
                }
                root.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }
        })
        .await;
}

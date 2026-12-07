//! 实际挂载 Lua 展示、主题和工具接口，检查契约、替换及关闭回收
use super::*;
#[tokio::test]
async fn portable_scene_and_independent_theme_examples_use_the_same_surface_contract()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, manager) = setup().await;
            let desktop = magumu_tui::components::DesktopSession::mount(
                &client,
                magumu_tui::Bindings::default(),
            )
            .await
            .unwrap();
            manager.set_ui(desktop.owner_context());
            let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("components");
            manager.load_file(&base.join("scene.json")).await.unwrap();
            let original = desktop.inspect().await.unwrap();
            let text = original
                .buffers
                .iter()
                .find(|buffer| buffer.text.contains("组件定义结构"))
                .expect("portable Lua must commit an actual Surface")
                .text
                .clone();
            assert!(text.contains("左侧") && text.contains("右侧"));
            let appearance = desktop.appearance().unwrap();
            let before = appearance.snapshot();
            manager.load_file(&base.join("theme.json")).await.unwrap();
            assert!(appearance.list().contains(&"example-theme".into()));
            assert_eq!(appearance.snapshot().revision, before.revision);
            appearance
                .select(before.revision, "example-theme")
                .await
                .unwrap();
            assert!(appearance.theme().assigned("example.panel.title"));
            let after = desktop.inspect().await.unwrap();
            assert!(after.buffers.iter().any(|buffer| buffer.text == text));
            assert!(
                client.snapshot().await.unwrap().runs.is_empty(),
                "配色和节点不能触发业务任务"
            );
            manager.unload("example-scene").await.unwrap();
            assert!(
                desktop
                    .inspect()
                    .await
                    .unwrap()
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text == text && buffer.offline)
            );
            manager.unload("example-theme").await.unwrap();
            assert!(!appearance.list().contains(&"example-theme".into()));
            assert_eq!(appearance.snapshot().settings.theme, "frappe");
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await
}
#[tokio::test]
async fn portable_tool_presenter_publishes_its_structured_reflection_contract()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, manager) = setup().await;
            let directory = tempfile::tempdir().unwrap();
            let spec = ToolSpec {
                default_policy: None,
                name: "fs.read".into(),
                description: "reflection fixture".into(),
                input: serde_json::json!({"type": "object"}),
                output: serde_json::json!({"type": "object"}),
                generation: 0,
                permission: Permission::Read,
                parallel: true,
            };
            let interface =
                magumu_run_controller::components::tool::contract(&spec)
                    .interface
                    .key();
            let source = format!(
                r#"return function(ctx)
                    return ctx:object(ctx:describe('{interface}'), {{
                        execute = function() error('must not execute') end,
                    }})
                end"#
            );
            std::fs::write(directory.path().join("tool.lua"), source).unwrap();
            let manifest = serde_json::json!({
                "name": "reflection-tool",
                "backend": "lua",
                "backend_version": 2,
                "path": "tool.lua",
                "target": {"kind": "tool", "spec": spec},
            });
            let path = directory.path().join("tool.json");
            std::fs::write(&path, manifest.to_string()).unwrap();
            manager.load_file(&path).await.unwrap();
            let snapshot = client.snapshot().await.unwrap();
            let published = snapshot
                .catalog
                .iter()
                .find(|spec| spec.name == "fs.read")
                .unwrap();
            let binding =
                magumu_tui::components::tool_presenters::bindings::interface(
                    published,
                );
            let desktop = magumu_tui::components::DesktopSession::mount(
                &client,
                magumu_tui::Bindings::default(),
            )
            .await
            .unwrap();
            manager.set_ui(desktop.owner_context());

            // 加载真实示例会执行注册及自定义ready契约的结构化反射解码
            let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("components");
            // generation是进程级唯一身份，并行测试不能假设第一次注册总为1。
            let old_binding = "ui.tool_binding_66732e72656164_1/v2";
            let source =
                std::fs::read_to_string(base.join("tool-presenter.lua"))
                    .unwrap()
                    .replace(old_binding, &binding)
                    .replace(
                        "generation = ctx:integer('1', false)",
                        &format!(
                            "generation = ctx:integer('{}', false)",
                            published.generation,
                        ),
                    );
            std::fs::write(directory.path().join("tool-presenter.lua"), source)
                .unwrap();
            let manifest =
                std::fs::read_to_string(base.join("tool-presenter.json"))
                    .unwrap()
                    .replace(old_binding, &binding);
            let presenter = directory.path().join("tool-presenter.json");
            std::fs::write(&presenter, manifest).unwrap();
            manager.load_file(&presenter).await.unwrap();
            let snapshot = client.snapshot().await.unwrap();
            assert!(snapshot.tools.is_empty());
            assert!(snapshot.runs.is_empty());

            manager.unload("example-tool-presenter").await.unwrap();
            desktop.close().await.unwrap();
            manager.unload("reflection-tool").await.unwrap();
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
#[tokio::test]
async fn loading_a_tool_publishes_its_catalog_and_readonly_ui_binding_before_first_execution()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, manager) = setup().await;
            let directory = tempfile::tempdir().unwrap();
            let spec = ToolSpec {
                default_policy: None,
                name: "late.tool".into(),
                description: "late".into(),
                input: serde_json::json!({"type": "object"}),
                output: serde_json::json!({"type": "object"}),
                generation: 0,
                permission: Permission::Read,
                parallel: true,
            };
            let interface =
                magumu_run_controller::components::tool::contract(&spec)
                    .interface
                    .key();
            let source = format!(
                r#"
                return function(ctx)
                    return ctx:object(ctx:describe('{interface}'), {{
                        execute = function()
                            error('publication must not execute a tool')
                        end,
                    }})
                end
            "#
            );
            std::fs::write(directory.path().join("tool.lua"), source).unwrap();
            let path = directory.path().join("tool.json");
            let manifest = serde_json::json!({
                "name": "late-tool",
                "backend": "lua",
                "backend_version": 2,
                "path": "tool.lua",
                "target": {"kind": "tool", "spec": spec}
            });
            std::fs::write(&path, manifest.to_string()).unwrap();

            // 加载成功就要发布实际工具代次，不必先执行一次工具
            manager.load_file(&path).await.unwrap();
            let snapshot = client.snapshot().await.unwrap();
            let published = snapshot
                .catalog
                .iter()
                .find(|spec| spec.name == "late.tool")
                .expect(
                    "a successful load must publish the actual catalog entry",
                );
            let desktop = magumu_tui::components::DesktopSession::mount(
                &client,
                magumu_tui::Bindings::default(),
            )
            .await
            .unwrap();
            let name =
                magumu_tui::components::tool_presenters::bindings::interface(
                    published,
                );
            let scope = application
                .scope_root("tool-binding-test", vec![name.clone()])
                .await
                .unwrap();
            let binding = scope.require(&name).await.unwrap();
            let description =
                scope.call(&binding, "describe", vec![]).await.unwrap();
            let described =
                <ToolSpec as composition_compat::ComponentValue>::from_value(
                    description,
                )
                .unwrap();
            assert_eq!(described.generation, published.generation);
            assert!(client.snapshot().await.unwrap().tools.is_empty());

            scope.close().await.unwrap();
            desktop.close().await.unwrap();
            manager.unload("late-tool").await.unwrap();
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await
}
#[tokio::test]
async fn explicit_native_backend_target_can_prepare_and_activate_a_lua_model() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, manager) = setup().await;
            let directory = tempfile::tempdir().unwrap();
            let runtime = directory.path().join("runtime.json");
            let config = serde_json::json!({
                "name": "runtime",
                "backend": "native",
                "path": super::test_language::library_path(),
                "target": {"kind": "backend", "language": "lua", "version": 2}
            });
            std::fs::write(&runtime, config.to_string()).unwrap();

            manager.load_file(&runtime).await.unwrap();
            let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("components/model.json");
            let result = manager.load_file(&manifest).await;
            assert!(
                result.is_ok(),
                "{result:?} state={:#?}",
                application.status().await.unwrap()
            );

            // 经真实管理契约读取列表；退役发现入口后，脚本工厂仍固定旧代码
            let scope = application
                .scope("inventory.test", vec!["app.components/v3".into()])
                .await
                .unwrap();
            let object = scope.require("app.components/v3").await.unwrap();
            let inventory_client =
                service::ManagerServiceClient::new(object, scope.context())
                    .unwrap();
            let before = inventory_client.list().await.unwrap().unwrap();
            let runtime = before
                .modules
                .iter()
                .find(|module| module.name == "runtime")
                .unwrap();
            assert_eq!(runtime.state, inventory::ModuleState::Active);
            assert!(runtime.epoch.is_some());
            assert!(runtime.native_instances > 0);

            manager.unload("runtime").await.unwrap();
            let after = inventory_client.list().await.unwrap().unwrap();
            assert!(
                !after.modules.iter().any(|module| module.name == "runtime")
            );
            let retained = after
                .retained_code
                .iter()
                .find(|code| code.name == "runtime")
                .unwrap();
            assert!(retained.native_instances > 0);

            manager.unload("demo-model").await.unwrap();
            let released = inventory_client.list().await.unwrap().unwrap();
            assert!(released.modules.is_empty());
            assert!(released.retained_code.is_empty());
            scope.close().await.unwrap();
            drop(inventory_client);

            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
async fn setup() -> (Application, Client, Rc<Manager>) {
    let application = Application::new();
    super::test_language::install(&application).await;
    let tools = Tools::in_application(application.clone());
    let client = start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        tools.clone(),
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    client.snapshot().await.unwrap();
    let manager = Manager::install(application.clone(), tools).await.unwrap();
    (application, client, manager)
}
#[tokio::test]
async fn module_model_is_used_and_ui_can_publish_unknown_contract_and_live_command()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, manager) = setup().await;
            let directory = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "components".into(),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap();
            let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("components");
            manager.load_file(&base.join("model.json")).await.unwrap();
            let turn = client
                .command(Command::SendMessage {
                    agent,
                    text: "module actual request".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    assert!(
                        !matches!(
                            snapshot.turns[&turn].execution.state,
                            TaskState::Failed | TaskState::Interrupted
                        ),
                        "轮次失败：{:?}",
                        snapshot.turns[&turn]
                    );
                    if snapshot.turns[&turn].execution.state == TaskState::Completed {
                        assert!(snapshot.tasks.is_empty());
                        assert_eq!(
                            snapshot.execution_subject(turn),
                            Some(magumu_run_controller::ExecutionSubject::ConversationTurn(turn))
                        );
                        assert!(
                            snapshot
                                .runs
                                .values()
                                .any(|run| run.text == "Lua组件模型已完成请求")
                        );
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let desktop = magumu_tui::components::DesktopSession::mount(
                &client,
                magumu_tui::Bindings::default(),
            )
            .await
            .unwrap();
            manager.set_ui(desktop.owner_context());
            manager.load_file(&base.join("panel.json")).await.unwrap();
            manager
                .install_commands(&desktop.owner_context())
                .await
                .unwrap();
            desktop
                .dispatch(magumu_tui::components::InputAction::State)
                .await
                .unwrap();
            let snapshot = desktop.inspect().await.unwrap();
            assert!(
                snapshot
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text == "来自动态Lua组件的面板")
            );
            assert!(
                snapshot
                    .commands
                    .iter()
                    .any(|command| command.name == "/panel-hello")
            );
            // 从真实输入路由执行Lua回调，验证Result<Execution>而不只验证注册
            use magumu_tui::components::InputAction;
            desktop
                .dispatch(InputAction::Invoke {
                    action: "ui.focus_editor".into(),
                    args: serde_json::Value::Null,
                })
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Paste("/panel-hello ".into()))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Invoke {
                    action: "edit.submit".into(),
                    args: serde_json::Value::Null,
                })
                .await
                .unwrap();
            assert!(
                desktop
                    .inspect()
                    .await
                    .unwrap()
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text.trim_end() == "命令已执行：/panel-hello")
            );
            manager.unload("example-panel").await.unwrap();
            desktop
                .dispatch(magumu_tui::components::InputAction::State)
                .await
                .unwrap();
            let snapshot = desktop.inspect().await.unwrap();
            assert!(
                !snapshot
                    .commands
                    .iter()
                    .any(|command| command.name == "/panel-hello")
            );
            assert!(snapshot.buffers.iter().any(
                |buffer| buffer.offline && buffer.text.trim_end() == "命令已执行：/panel-hello"
            ));
            desktop.close().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

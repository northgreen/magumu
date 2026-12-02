//! 使用真实生成契约验证扩展候选的预算、所有权和单参数边界。
use super::*;
use composition_compat::{ExportObject, ObjectRef, component_interface};
use magumu_tui::components::command_registry as registry;
use magumu_tui::{
    SlashCommand,
    command_syntax::{
        ArgumentKind, ArgumentSpec, CommandSyntax, Entity, PathBase,
    },
};
use std::cell::{Cell, RefCell};

struct ProbeHandler(Rc<Cell<usize>>);
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl ProbeHandler {
    /// 测试处理器只计数；任何候选查询都不应调用它。
    pub fn invoke(
        &self,
        _request: registry::Invocation,
    ) -> composition_compat::Result<Result<registry::Execution>> {
        self.0.set(self.0.get() + 1);
        Ok(Ok(registry::Execution::Notice("executed".into())))
    }
}
struct ProbeCompleter {
    calls: Rc<Cell<usize>>,
    values: Rc<RefCell<Vec<registry::CompleteValue>>>,
    delay: Duration,
}
#[component_interface(
    namespace = "ui",
    name = "argument_completer",
    version = 1
)]
impl ProbeCompleter {
    /// 延迟是协作式等待，用于验证超时不堵住编辑循环。
    pub async fn complete(
        &self,
        _request: registry::CompleteInput,
    ) -> composition_compat::Result<Result<Vec<registry::CompleteValue>>> {
        self.calls.set(self.calls.get() + 1);
        tokio::time::sleep(self.delay).await;
        Ok(Ok(self.values.borrow().clone()))
    }
}
struct Probe {
    scope: composition_host::Scope,
    directory: registry::CommandDirectoryClient,
    generation: u64,
    executed: Rc<Cell<usize>>,
    calls: Rc<Cell<usize>>,
}
impl Probe {
    async fn register(
        app: &Application,
        kind: ArgumentKind,
        value: &str,
        delay: Duration,
    ) -> Self {
        let scope = app
            .scope_root(
                "test.argument-provider",
                vec![registry::INTERFACE.into()],
            )
            .await
            .unwrap();
        let directory = registry::CommandDirectoryClient::new(
            scope.require(registry::INTERFACE).await.unwrap(),
            scope.context(),
        )
        .unwrap();
        let executed = Rc::new(Cell::new(0));
        let calls = Rc::new(Cell::new(0));
        let handler = Rc::new(ProbeHandler(executed.clone()))
            .export(&app.executor(), scope.context())
            .unwrap();
        let completer = Rc::new(ProbeCompleter {
            calls: calls.clone(),
            values: Rc::new(RefCell::new(vec![registry::CompleteValue {
                revision: 1,
                value: value.into(),
                label: "候选".into(),
                description: "测试自有值".into(),
            }])),
            delay,
        })
        .export(&app.executor(), scope.context())
        .unwrap();
        let syntax = CommandSyntax::sequence(vec![ArgumentSpec::required(
            "value", kind,
        )]);
        let spec = SlashCommand {
            name: "/probe".into(),
            usage: syntax.usage(),
            syntax,
            description: "扩展候选测试".into(),
            shortcut: None,
            generation: 0,
        };
        directory
            .register_completed(
                spec,
                ObjectRef::new(handler).unwrap(),
                ObjectRef::new(completer).unwrap(),
            )
            .await
            .unwrap();
        let generation = directory
            .snapshot()
            .await
            .unwrap()
            .into_iter()
            .find(|spec| spec.name == "/probe")
            .unwrap()
            .generation;
        Self {
            scope,
            directory,
            generation,
            executed,
            calls,
        }
    }
    async fn complete(&self) -> Result<Vec<registry::CompleteValue>> {
        self.directory
            .complete(registry::CompleteRequest {
                text: "/probe ".into(),
                cursor: 7,
                generation: self.generation,
            })
            .await
            .unwrap()
    }
}
#[tokio::test]
async fn malformed_candidates_are_rejected_without_executing_the_handler() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            let probe = Probe::register(
                &app,
                ArgumentKind::Entity(Entity::Custom("own".into())),
                "injected\n/quit",
                Duration::ZERO,
            )
            .await;
            assert!(matches!(
                probe.complete().await,
                Err(Error::InvalidOutput(_))
            ));
            assert_eq!(probe.calls.get(), 1);
            assert_eq!(probe.executed.get(), 0);
            probe.scope.close().await.unwrap();
            close(app, client, desktop).await;
        })
        .await;
}
#[tokio::test]
async fn slow_provider_times_out_and_accepted_calls_are_drained_on_close() {
    tokio::task::LocalSet::new().run_until(async {
        let (app, client, desktop, _dir) = setup().await;
        let probe = Probe::register(&app, ArgumentKind::Entity(Entity::Custom("own".into())),
            "late", Duration::from_millis(200)).await;
        let result = tokio::time::timeout(Duration::from_secs(2), probe.complete()).await.unwrap();
        assert!(matches!(result, Err(Error::InvalidTransition(message)) if message.contains("100ms")));
        assert_eq!(probe.executed.get(), 0);
        assert_eq!(probe.calls.get(), 1);
        probe.scope.close().await.unwrap();
        close(app, client, desktop).await;
    }).await;
}
#[tokio::test]
async fn configuration_paths_use_the_command_owner_not_the_host_filesystem() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            let probe = Probe::register(
                &app,
                ArgumentKind::Path {
                    base: PathBase::Configuration,
                    directories: false,
                    extensions: vec!["json".into()],
                },
                "不存在于宿主的配置目录/值.json",
                Duration::ZERO,
            )
            .await;
            desktop
                .dispatch(InputAction::Paste("/probe ".into()))
                .await
                .unwrap();
            settle(&desktop).await;
            key(&desktop, KeyCode::Tab).await;
            wait_text(&desktop, "/probe 不存在于宿主的配置目录/值.json ").await;
            assert!(probe.calls.get() >= 2, "接受前必须再次检查候选来源");
            assert_eq!(probe.executed.get(), 0);
            probe.scope.close().await.unwrap();
            close(app, client, desktop).await;
        })
        .await;
}

#[tokio::test]
async fn lua_owned_values_complete_a_token_and_unload_revokes_the_old_generation()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            let mut loader = composition_compat::Loader::new(
                app.executor(),
                app.interfaces(),
            );
            loader.backend("lua", composition_lua::LuaJit).unwrap();
            let definition = composition_compat::Definition {
                name: "test.lua-argument".into(),
                backend: "lua".into(),
                source: include_str!("fixtures/complete.lua").into(),
                inject: vec![registry::INTERFACE.into()],
                provide: vec![],
            };
            let component = app
                .mount(
                    loader.load(definition).unwrap(),
                    composition_core::View::default(),
                )
                .await
                .unwrap();
            let scope = app
                .scope_root(
                    "test.lua-directory",
                    vec![registry::INTERFACE.into()],
                )
                .await
                .unwrap();
            let directory = registry::CommandDirectoryClient::new(
                scope.require(registry::INTERFACE).await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let generation = directory
                .snapshot()
                .await
                .unwrap()
                .into_iter()
                .find(|command| command.name == "/lua-value")
                .unwrap()
                .generation;

            prepare(&desktop).await;
            desktop
                .dispatch(InputAction::Paste("/lua-value Lu".into()))
                .await
                .unwrap();
            settle(&desktop).await;
            key(&desktop, KeyCode::Tab).await;
            wait_text(&desktop, "/lua-value \"Lua 中文 value\" ").await;
            assert!(client.snapshot().await.unwrap().runs.is_empty());

            app.retire(component).await.unwrap();
            let text = "/lua-value Lu";
            assert!(
                directory
                    .complete(registry::CompleteRequest {
                        text: text.into(),
                        cursor: text.len(),
                        generation,
                    })
                    .await
                    .unwrap()
                    .is_err()
            );
            scope.close().await.unwrap();
            close(app, client, desktop).await;
        })
        .await;
}

//! 经共享 Application 调用显式 Lua Backend，不静态链接或隐式安装解释器
//! 每次工具调用独立受限状态，服务作用域负责清理，不累计到 agent 退出
use crate::*;
use composition_compat::{
    ComponentValue, Data, Definition, Interfaces, Loader, LocalExecutor,
    Value as Foreign,
};
use composition_core::{Runtime, View};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc, time::Duration};

/// Lua 工具装配句柄；每次调用拥有独立 core fiber 和解释器状态
pub struct LuaTools {
    runtime: Runtime,
    executor: LocalExecutor,
    application: Application,
    owns_host: bool,
}
impl LuaTools {
    /// 创建自有 Application 的句柄；需显式装配语言后端，不启动解释器
    pub fn new() -> Result<Self> {
        Self::with_host(Application::new(), true)
    }
    /// 复用宿主 application；close 不关闭外部所有的应用
    pub fn in_application(application: Application) -> Result<Self> {
        Self::with_host(application, false)
    }
    fn with_host(application: Application, owns_host: bool) -> Result<Self> {
        let executor = application.executor();
        Ok(Self {
            runtime: application.runtime(),
            executor,
            application,
            owns_host,
        })
    }
    /// 经显式后端准备 source，再将 spec 注册到 tools，返回代次撤销回执
    ///
    /// 源码超过 128KiB 或契约非法为 Configuration，后端失败保留 Language 错误
    /// 准备不执行任意顶层代码；调用限制及新状态由语言后端执行
    pub async fn register(
        &self,
        tools: &Tools,
        spec: ToolSpec,
        source: String,
    ) -> Result<Registration> {
        let compiled =
            Self::prepare(&self.application, &spec.name, source).await?;
        self.register_prepared(tools, spec, compiled)
    }
    pub(crate) async fn prepare(
        application: &Application,
        name: &str,
        source: String,
    ) -> Result<composition_host::language::Compiled> {
        if source.len() > 131072 {
            return Err(Error::Configuration(
                "Lua tool source exceeds 128KiB".into(),
            ));
        }
        // 工具块返回 function(arguments, context)；拒绝 stdout 避免破坏终端帧。
        let source = format!(
            r#"local tool = (function()
{source}
end)()
return function(ctx)
    local input = ctx:call('tool.input/v2', nil)
    local result = tool(input, ctx)
    ctx:call('tool.output/v2', result)
end"#
        );
        // 后端只校验语法，不在注册时运行任意顶层代码。
        application.start().await.map_err(foreign_error)?;
        application
            .prepare_language(
                "lua",
                2,
                composition_compat::language::Prepare {
                    name: name.into(),
                    source,
                    options: Data::Map(Default::default()),
                    limits: composition_compat::language::Limits::tool(),
                },
            )
            .await
            .map_err(foreign_error)
    }
    pub(crate) fn register_prepared(
        &self,
        tools: &Tools,
        spec: ToolSpec,
        compiled: composition_host::language::Compiled,
    ) -> Result<Registration> {
        tools.attach(self.application.clone())?;
        tools.register(
            spec,
            LuaTool {
                application: self.application.clone(),
                runtime: self.runtime.clone(),
                executor: self.executor.clone(),
                compiled,
            },
        )
    }
    /// 仅关闭自有 Application 并等待清理；外部宿主由其所有者负责关闭
    pub async fn close(&self) -> Result<()> {
        if !self.owns_host {
            return Ok(());
        }
        self.application.shutdown().await.map_err(foreign_error)
    }
    /// 读取当前进程组件诊断；pending_effects 是资源回执数，不是在途调用数
    pub async fn status(&self) -> Result<Vec<ComponentStatus>> {
        let snapshot = self
            .runtime
            .status()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
        Ok(snapshot
            .fibers
            .iter()
            .map(|f| ComponentStatus {
                requires: f
                    .required
                    .iter()
                    .map(|key| {
                        self.application
                            .interfaces()
                            .name_for(*key)
                            .unwrap_or_else(|| format!("{key:?}"))
                    })
                    .collect(),
                provides: f
                    .provided
                    .iter()
                    .map(|key| {
                        self.application
                            .interfaces()
                            .name_for(*key)
                            .unwrap_or_else(|| format!("{key:?}"))
                    })
                    .collect(),
                id: format!("{:?}", f.id),
                parent: f.parent.map(|parent| format!("{parent:?}")),
                retired: f.retired,
                pending_effects: f.pending_effects,
                failed_effect: f.failed_effect.clone(),
                error: f.error.as_ref().map(ToString::to_string),
                dependencies: f
                    .dependencies
                    .iter()
                    .map(|(slot, binding)| crate::ComponentDependency {
                        slot: self
                            .application
                            .interfaces()
                            .name_for(*slot)
                            .unwrap_or_else(|| format!("{slot:?}")),
                        provider: snapshot
                            .get(binding.fiber)
                            .map(|provider| provider.name.clone())
                            .unwrap_or_default(),
                        provider_id: format!("{:?}", binding.fiber),
                        epoch: binding.epoch,
                    })
                    .collect(),
                name: f.name.clone(),
                state: format!("{:?}", f.state),
                epoch: f.epoch,
                blockers: f.blockers.iter().map(|b| format!("{b:?}")).collect(),
            })
            .collect())
    }
}
struct LuaTool {
    application: Application,
    runtime: Runtime,
    executor: LocalExecutor,
    compiled: composition_host::language::Compiled,
}
impl Tool for LuaTool {
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>> {
        let application = self.application.clone();
        let parent = crate::components::tool::current_scope();
        let (runtime, executor, compiled) = (
            self.runtime.clone(),
            self.executor.clone(),
            self.compiled.clone(),
        );
        Box::pin(async move {
            let output = Rc::new(RefCell::new(None));
            let slot = output.clone();
            // Input crosses through an opaque Value endpoint instead of textual
            // interpolation, preserving bytes, strings and injection boundaries.
            let arg = to_foreign(args)?;
            let local = executor.clone();
            // A per-call compatibility island gives input/result services fresh
            // identities and prevents state sharing between concurrent calls.
            let interfaces = Interfaces::default();
            interfaces.declare("tool.input/v2").map_err(foreign_error)?;
            interfaces
                .declare("tool.output/v2")
                .map_err(foreign_error)?;
            let island = Loader::new(local.clone(), interfaces.clone());
            let local2 = local.clone();
            let input = island
                .native(
                    Definition {
                        name: "tool-io".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![
                            "tool.input/v2".into(),
                            "tool.output/v2".into(),
                        ],
                    },
                    move |ctx, _| {
                        let (arg, slot, local) =
                            (arg.clone(), slot.clone(), local2.clone());
                        Box::pin(async move {
                            ctx.provide(
                                "tool.input/v2",
                                local.endpoint(move |_, _| {
                                    let arg = arg.clone();
                                    Box::pin(async move {
                                        Ok(composition_compat::Effect::read(
                                            arg,
                                        ))
                                    })
                                })?,
                            )
                            .await?;
                            ctx.provide(
                                "tool.output/v2",
                                local.endpoint(move |_, value| {
                                    let slot = slot.clone();
                                    Box::pin(async move {
                                        *slot.borrow_mut() = Some(value);
                                        Ok(composition_compat::Effect::read(
                                            Foreign::Null,
                                        ))
                                    })
                                })?,
                            )
                            .await?;
                            Ok(composition_compat::Effect::read(Foreign::Null))
                        })
                    },
                )
                .map_err(foreign_error)?;
            let owner = match &parent {
                Some(parent) => parent
                    .spawn(input, View::default())
                    .await
                    .map_err(foreign_error)?,
                None => runtime
                    .insert(input, View::default())
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))?,
            };
            let component = compiled
                .component(
                    &application,
                    Definition {
                        name: "lua-tool-call".into(),
                        backend: "lua".into(),
                        source: String::new(),
                        inject: vec![
                            "tool.input/v2".into(),
                            "tool.output/v2".into(),
                        ],
                        provide: vec![],
                    },
                    interfaces,
                )
                .map_err(foreign_error)?;
            let id = match &parent {
                Some(parent) => parent
                    .spawn(component, View::default())
                    .await
                    .map_err(foreign_error)?,
                None => runtime
                    .insert(component, View::default())
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))?,
            };
            let mut lifecycle = runtime.subscribe_lifecycle();
            let activation =
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        let snapshot =
                            runtime.status().await.map_err(|error| {
                                Error::Protocol(error.to_string())
                            })?;
                        if snapshot.get(id).is_some_and(|status| {
                            matches!(
                                status.state,
                                composition_core::FiberState::Active
                                    | composition_core::FiberState::Failed
                                    | composition_core::FiberState::Faulted
                            )
                        }) {
                            break Ok::<_, Error>(snapshot);
                        }
                        lifecycle.changed().await.map_err(|_| {
                            Error::Protocol(
                                composition_core::Error::RuntimeClosed
                                    .to_string(),
                            )
                        })?;
                    }
                })
                .await
                .map_err(|_| Error::Language {
                    backend: "luajit".into(),
                    message: "工具组件未在3秒内完成激活".into(),
                })
                .and_then(|result| result);
            // 激活观察超时仍拥有已接受的VM执行；先撤销并排空真实调用，
            // 再交还错误，避免上层关闭时遗留C调用和代码租约。
            if activation.is_err() {
                drain_call(&runtime, id).await?;
                application.retire(owner).await.map_err(foreign_error)?;
            }
            let snapshot = activation?;
            let error = snapshot.get(id).and_then(|s| s.error.clone());
            application.retire(id).await.map_err(foreign_error)?;
            application.retire(owner).await.map_err(foreign_error)?;
            if context.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(error) = error {
                return Err(Error::Language {
                    backend: "luajit".into(),
                    message: error.to_string(),
                });
            }
            let value = output.borrow_mut().take().ok_or_else(|| {
                Error::InvalidOutput("Lua returned no output".into())
            })?;
            from_foreign(value)
        })
    }
}

/// 排空已接受的执行，无硬抢占；生命周期通知避免等待同步C时占满宿主核。
async fn drain_call(
    runtime: &Runtime,
    id: composition_core::FiberId,
) -> Result<()> {
    let mut changes = runtime.subscribe_lifecycle();
    runtime
        .retire(id)
        .await
        .map_err(composition_compat::Error::from)
        .map_err(foreign_error)?;
    loop {
        let snapshot = runtime
            .status()
            .await
            .map_err(composition_compat::Error::from)
            .map_err(foreign_error)?;
        let Some(status) = snapshot.get(id) else {
            return Ok(());
        };
        if status.state == composition_core::FiberState::Faulted {
            return Err(foreign_error(composition_compat::Error::Core(
                composition_core::Error::Faulted(snapshot),
            )));
        }
        if status.retired
            && matches!(
                status.state,
                composition_core::FiberState::Inactive
                    | composition_core::FiberState::Failed
            )
            && status.pending_effects == 0
        {
            match runtime.remove_tree(id).await {
                Ok(()) | Err(composition_core::Error::UnknownFiber(_)) => {
                    return Ok(());
                }
                Err(composition_core::Error::NotRemovable(_)) => {}
                Err(error) => return Err(foreign_error(error.into())),
            }
        }
        changes.changed().await.map_err(|_| {
            foreign_error(composition_core::Error::RuntimeClosed.into())
        })?;
    }
}
fn foreign_error(error: composition_compat::Error) -> Error {
    match error {
        composition_compat::Error::Script(message) => Error::Language {
            backend: "luajit".into(),
            message,
        },
        other => Error::Protocol(other.to_string()),
    }
}
fn to_foreign(value: Value) -> Result<Foreign> {
    Data::from_json(value)
        .and_then(ComponentValue::into_value)
        .map_err(|error| Error::InvalidArguments(error.to_string()))
}
fn from_foreign(value: Foreign) -> Result<Value> {
    Data::from_value(value)
        .and_then(Data::into_json)
        .map_err(|error| Error::InvalidOutput(error.to_string()))
}

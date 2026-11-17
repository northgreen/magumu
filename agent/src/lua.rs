use crate::*;
use composition_compat::{Definition, Interfaces, Loader, LocalExecutor, Value as Foreign};
use composition_core::{Runtime, View};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc, time::Duration};

/// Each tool call owns a core fiber and a fresh Lua state, so its host subeffects
/// are drained at call completion, not accumulated until a long-lived agent exits.
pub struct LuaTools {
    runtime: Runtime,
    executor: LocalExecutor,
    loader: Rc<Loader>,
    application: Application,
    owns_host: bool,
}
impl LuaTools {
    pub fn new() -> Result<Self> {
        Self::with_host(Application::new(), true)
    }
    pub fn in_application(application: Application) -> Result<Self> {
        Self::with_host(application, false)
    }
    fn with_host(application: Application, owns_host: bool) -> Result<Self> {
        let executor = application.executor();
        let interfaces = Interfaces::default();
        let mut loader = Loader::new(executor.clone(), interfaces);
        loader
            .backend(
                "lua-tool",
                composition_lua::BoundedLuaJit {
                    instruction_limit: 2_000_000,
                    timeout: Duration::from_secs(2),
                },
            )
            .map_err(foreign_error)?;
        Ok(Self {
            runtime: application.runtime(),
            executor,
            loader: Rc::new(loader),
            application,
            owns_host,
        })
    }
    pub fn register(&self, tools: &Tools, spec: ToolSpec, source: String) -> Result<Registration> {
        tools.attach(self.application.clone())?;
        if source.len() > 131072 {
            return Err(Error::Configuration(
                "Lua tool source exceeds 128KiB".into(),
            ));
        }
        // The tool chunk returns function(arguments, context). It must not write
        // stdout; log output is rejected rather than corrupting terminal frames.
        let original = source.clone();
        let source = format!(
            "local tool=(function()\n{source}\nend)(); return function(ctx) error('factory must be bound to call arguments') end"
        );
        // Validate syntax via backend without running arbitrary top-level code.
        let definition = Definition {
            name: spec.name.clone(),
            backend: "lua-tool".into(),
            source,
            inject: vec![],
            provide: vec![],
        };
        self.loader
            .load(definition.clone())
            .map_err(foreign_error)?;
        tools.register(
            spec,
            LuaTool {
                application: self.application.clone(),
                runtime: self.runtime.clone(),
                loader: self.loader.clone(),
                executor: self.executor.clone(),
                source: original,
            },
        )
    }
    pub async fn close(&self) -> Result<()> {
        if !self.owns_host {
            return Ok(());
        }
        self.application.shutdown().await.map_err(foreign_error)
    }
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
    loader: Rc<Loader>,
    executor: LocalExecutor,
    source: String,
}
impl Tool for LuaTool {
    fn execute(&self, context: ToolContext, args: Value) -> LocalFuture<Result<Value>> {
        let application = self.application.clone();
        let parent = crate::components::tool::current_scope();
        let (runtime, loader, executor, source) = (
            self.runtime.clone(),
            self.loader.clone(),
            self.executor.clone(),
            self.source.clone(),
        );
        Box::pin(async move {
            let output = Rc::new(RefCell::new(None));
            let slot = output.clone();
            // Input crosses through an opaque Value endpoint instead of textual
            // interpolation, preserving bytes, strings and injection boundaries.
            let arg = to_foreign(args)?;
            let local = executor.clone();
            let source = format!(
                "print=function() error('use tool results/progress, not stdout') end; local tool=(function()\n{source}\nend)(); return function(ctx) return tool(ctx:call('tool.input/v1', nil), ctx) end"
            );
            // A per-call compatibility island gives input/result services fresh
            // identities and prevents state sharing between concurrent calls.
            let interfaces = Interfaces::default();
            interfaces.declare("tool.input/v1").map_err(foreign_error)?;
            interfaces
                .declare("tool.output/v1")
                .map_err(foreign_error)?;
            let mut island = Loader::new(local.clone(), interfaces);
            island
                .backend(
                    "lua",
                    composition_lua::BoundedLuaJit {
                        instruction_limit: 2_000_000,
                        timeout: Duration::from_secs(2),
                    },
                )
                .map_err(foreign_error)?;
            let source=source.replace("return tool(ctx:call('tool.input/v1', nil), ctx)","local result=tool(ctx:call('tool.input/v1', nil), ctx); ctx:call('tool.output/v1', result)");
            let local2 = local.clone();
            let input = island
                .native(
                    Definition {
                        name: "tool-io".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec!["tool.input/v1".into(), "tool.output/v1".into()],
                    },
                    move |ctx, _| {
                        let (arg, slot, local) = (arg.clone(), slot.clone(), local2.clone());
                        Box::pin(async move {
                            ctx.provide(
                                "tool.input/v1",
                                local.endpoint(move |_, _| {
                                    let arg = arg.clone();
                                    Box::pin(
                                        async move { Ok(composition_compat::Effect::read(arg)) },
                                    )
                                })?,
                            )
                            .await?;
                            ctx.provide(
                                "tool.output/v1",
                                local.endpoint(move |_, value| {
                                    let slot = slot.clone();
                                    Box::pin(async move {
                                        *slot.borrow_mut() = Some(value);
                                        Ok(composition_compat::Effect::read(Foreign::Null))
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
            let component = island
                .load(Definition {
                    name: "lua-tool-call".into(),
                    backend: "lua".into(),
                    source,
                    inject: vec!["tool.input/v1".into(), "tool.output/v1".into()],
                    provide: vec![],
                })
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
            let snapshot = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let snapshot = runtime
                        .status()
                        .await
                        .map_err(|error| Error::Protocol(error.to_string()))?;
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
                    tokio::task::yield_now().await
                }
            })
            .await
            .map_err(|_| Error::Language {
                backend: "luajit".into(),
                message: "工具组件未在3秒内完成激活".into(),
            })??;
            let error = snapshot.get(id).and_then(|s| s.error.clone());
            application.retire(id).await.map_err(foreign_error)?;
            application.retire(owner).await.map_err(foreign_error)?;
            drop(loader);
            if context.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(error) = error {
                return Err(Error::Language {
                    backend: "luajit".into(),
                    message: error.to_string(),
                });
            }
            let value = output
                .borrow_mut()
                .take()
                .ok_or_else(|| Error::InvalidOutput("Lua returned no output".into()))?;
            from_foreign(value)
        })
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
    Ok(match value {
        Value::Null => Foreign::Null,
        Value::Bool(v) => Foreign::Bool(v),
        Value::Number(v) => {
            if let Some(i) = v.as_i64() {
                Foreign::Integer(i)
            } else {
                Foreign::Float(
                    v.as_f64()
                        .ok_or_else(|| Error::InvalidArguments("number range".into()))?,
                )
            }
        }
        Value::String(v) => Foreign::String(v),
        Value::Array(v) => Foreign::List(v.into_iter().map(to_foreign).collect::<Result<_>>()?),
        Value::Object(v) => Foreign::Map(
            v.into_iter()
                .map(|(k, v)| Ok((k, to_foreign(v)?)))
                .collect::<Result<_>>()?,
        ),
    })
}
fn from_foreign(value: Foreign) -> Result<Value> {
    Ok(match value {
        Foreign::Null => Value::Null,
        Foreign::Bool(v) => Value::Bool(v),
        Foreign::Integer(v) => serde_json::json!(v),
        Foreign::Float(v) => serde_json::Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| Error::InvalidOutput("nonfinite float".into()))?,
        Foreign::String(v) => Value::String(v),
        Foreign::List(v) => Value::Array(v.into_iter().map(from_foreign).collect::<Result<_>>()?),
        Foreign::Map(v) => Value::Object(
            v.into_iter()
                .map(|(k, v)| Ok((k, from_foreign(v)?)))
                .collect::<Result<_>>()?,
        ),
        _ => {
            return Err(Error::InvalidOutput(
                "tool JSON cannot contain callable/bytes handles".into(),
            ));
        }
    })
}

//! 工具目录是独立core服务，注册回执归实际ToolProvider而不是临时查询者
use crate::*;
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
pub const INTERFACE: &str = "agent.tools/v1";
pub fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "agent".into(),
            name: "tools".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "register".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
        ]),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工具目录组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
#[derive(Clone)]
struct Entry {
    spec: ToolSpec,
    owner: composition_core::BindingId,
}
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("工具目录契约不匹配".into()));
        }
        return Ok(());
    }
    let entries = Rc::new(RefCell::new(BTreeMap::<String, Entry>::new()));
    let runtime = application.runtime();
    application
        .provide(contract(), move |owner, executor| {
            let entries = entries.clone();
            let runtime = runtime.clone();
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    contract(),
                    move |caller, method, mut args| {
                        let entries = entries.clone();
                        let runtime = runtime.clone();
                        Box::pin(async move {
                            let status = runtime.status().await?;
                            if method == "snapshot" {
                                let specs = entries
                                    .borrow()
                                    .values()
                                    .filter(|entry| {
                                        status.get(entry.owner.fiber).is_some_and(|fiber| {
                                            fiber.epoch == entry.owner.epoch
                                                && !fiber.retired
                                                && fiber.state
                                                    == composition_core::FiberState::Active
                                        })
                                    })
                                    .map(|entry| entry.spec.clone())
                                    .collect::<Vec<_>>();
                                return Ok(Effect::read(Wire::String(
                                    serde_json::to_string(&specs).map_err(foreign)?,
                                )));
                            }
                            let Wire::String(input) = args.remove(0) else {
                                unreachable!()
                            };
                            let spec: ToolSpec = serde_json::from_str(&input).map_err(foreign)?;
                            crate::tools::validate_spec(&spec).map_err(foreign)?;
                            if spec.generation == 0 {
                                return Err(foreign("工具generation必须由宿主分配"));
                            }
                            if let Some(previous) = entries.borrow().get(&spec.name)
                                && status.get(previous.owner.fiber).is_some_and(|fiber| {
                                    fiber.epoch == previous.owner.epoch && !fiber.retired
                                })
                            {
                                return Err(foreign("工具名已有活跃提供者"));
                            }
                            let identity = caller.identity();
                            let name = spec.name.clone();
                            entries.borrow_mut().insert(
                                name.clone(),
                                Entry {
                                    spec,
                                    owner: identity,
                                },
                            );
                            Ok(Effect::new(
                                Wire::Null,
                                Box::new(move |_| {
                                    Box::pin(async move {
                                        let mut entries = entries.borrow_mut();
                                        if entries
                                            .get(&name)
                                            .is_some_and(|entry| entry.owner == identity)
                                        {
                                            entries.remove(&name);
                                        }
                                        Ok(())
                                    })
                                }),
                            ))
                        })
                    },
                )
            })
        })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(crate) async fn snapshot(application: &Application) -> Result<Vec<ToolSpec>> {
    let scope = application
        .scope("tool.catalog", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let Wire::String(output) = scope
            .call(&object, "snapshot", vec![])
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("工具目录返回错误类型".into()));
        };
        let specs: Vec<ToolSpec> = serde_json::from_str(&output)?;
        for spec in &specs {
            crate::tools::validate_spec(spec)?;
        }
        Ok(specs)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}

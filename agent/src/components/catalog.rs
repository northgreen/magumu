//! 工具目录是独立core服务，注册回执归实际ToolProvider而不是临时查询者
use crate::*;
use composition_compat::{Contract, ExportObject, GuestContext, TypedEffect, component_interface};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
pub const INTERFACE: &str = "agent.tools/v1";
pub fn contract() -> Contract {
    CatalogService::contract()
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
pub(crate) struct CatalogService {
    entries: Rc<RefCell<BTreeMap<String, Entry>>>,
    runtime: composition_core::Runtime,
}
#[component_interface(namespace = "agent", name = "tools", version = 1)]
impl CatalogService {
    pub async fn snapshot(&self) -> composition_compat::Result<String> {
        let status = self.runtime.status().await?;
        let specs = self
            .entries
            .borrow()
            .values()
            .filter(|entry| {
                status.get(entry.owner.fiber).is_some_and(|fiber| {
                    fiber.epoch == entry.owner.epoch
                        && !fiber.retired
                        && fiber.state == composition_core::FiberState::Active
                })
            })
            .map(|entry| entry.spec.clone())
            .collect::<Vec<_>>();
        serde_json::to_string(&specs).map_err(foreign)
    }
    pub async fn register(
        &self,
        caller: GuestContext,
        input: String,
    ) -> composition_compat::Result<TypedEffect<()>> {
        let status = self.runtime.status().await?;
        let spec: ToolSpec = serde_json::from_str(&input).map_err(foreign)?;
        crate::tools::validate_spec(&spec).map_err(foreign)?;
        if spec.generation == 0 {
            return Err(foreign("工具generation必须由宿主分配"));
        }
        if let Some(previous) = self.entries.borrow().get(&spec.name)
            && status
                .get(previous.owner.fiber)
                .is_some_and(|fiber| fiber.epoch == previous.owner.epoch && !fiber.retired)
        {
            return Err(foreign("工具名已有活跃提供者"));
        }
        let identity = caller.identity();
        let name = spec.name.clone();
        self.entries.borrow_mut().insert(
            name.clone(),
            Entry {
                spec,
                owner: identity,
            },
        );
        let entries = self.entries.clone();
        // 原注册者退役只撤销自己的记录，不能删除后来同名的新代次
        Ok(TypedEffect::new(
            (),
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
    }
}
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("工具目录契约不匹配".into()));
        }
        return Ok(());
    }
    let entries = Rc::new(RefCell::new(BTreeMap::new()));
    let runtime = application.runtime();
    application
        .provide(contract(), move |owner, executor| {
            let service = Rc::new(CatalogService {
                entries: entries.clone(),
                runtime: runtime.clone(),
            });
            Box::pin(async move { service.export(&executor, owner) })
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
        let client = CatalogServiceClient::new(object, scope.context()).map_err(bridge)?;
        let output = client.snapshot().await.map_err(bridge)?;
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
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn generated_catalog_matches_previous_wire_contract() {
        let previous = Contract {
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
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}

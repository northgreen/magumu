//! 工具目录是独立core服务；注册回执归实际 ToolProvider，临时查询者只读目录
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, TypedEffect, component_interface,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
/// 应用级工具目录接口，不包含任意执行权限
pub const INTERFACE: &str = "agent.tools/v2";
/// 返回类型化工具快照与注册回执契约
pub fn contract() -> Contract {
    CatalogService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工具目录组件调用失败：{error}"))
}
#[derive(Clone)]
struct Entry {
    spec: ToolSpec,
    owner: composition_core::BindingId,
}
#[derive(composition_host::Component)]
struct CatalogService {
    #[input]
    entries: Rc<RefCell<BTreeMap<String, Entry>>>,
    #[input]
    runtime: composition_core::Runtime,
}
#[component_interface(namespace = "agent", name = "tools", version = 2)]
impl CatalogService {
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<ToolSpec>> {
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
        Ok(specs)
    }
    pub async fn register(
        &self,
        caller: GuestContext,
        spec: ToolSpec,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let status = self.runtime.status().await?;
        if let Err(error) = crate::tools::validate_spec(&spec) {
            return Ok(TypedEffect::read(Err(error)));
        }
        if spec.generation == 0 {
            return Ok(TypedEffect::read(Err(Error::InvalidArguments(
                "工具generation必须由宿主分配".into(),
            ))));
        }
        if let Some(previous) = self.entries.borrow().get(&spec.name)
            && status.get(previous.owner.fiber).is_some_and(|fiber| {
                fiber.epoch == previous.owner.epoch && !fiber.retired
            })
        {
            return Ok(TypedEffect::read(Err(Error::ToolUnavailable(
                "工具名已有活跃提供者".into(),
            ))));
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
            Ok(()),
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
    if let Ok(previous) =
        application.interfaces().describe_descriptor(INTERFACE)
    {
        if previous.fingerprint()
            != CatalogService::contract_descriptor()
                .map_err(bridge)?
                .fingerprint()
        {
            return Err(Error::Configuration("工具目录契约不匹配".into()));
        }
        return Ok(());
    }
    let entries = Rc::new(RefCell::new(BTreeMap::new()));
    let runtime = application.runtime();
    application
        .install::<CatalogService>(CatalogServiceInputs { entries, runtime })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(crate) async fn snapshot(
    application: &Application,
) -> Result<Vec<ToolSpec>> {
    let scope = application
        .scope("tool.catalog", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = CatalogServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        let specs = client.snapshot().await.map_err(bridge)?;
        let bytes = crate::compute_payload::capacity(&specs);
        application
            .compute()
            .run(bytes, move || {
                tracing::debug!(
                    event = "tool_catalog_validation_compute",
                    thread = ?std::thread::current().id(),
                    "工具目录声明校验进入计算域"
                );
                for spec in &specs {
                    crate::tools::validate_spec(spec)?;
                }
                Ok(specs)
            })
            .await
            .map_err(crate::compute_error::map)?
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
    fn generated_catalog_rejects_previous_wire_contract() {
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
        assert_ne!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}

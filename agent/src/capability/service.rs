//! 外置工具组登记协议；注册只产生候选，可信发布权留在宿主。
use super::*;
use crate::Application;
use composition_compat::{
    Contract, ExportObject, GuestContext, TypedEffect, component_interface,
};

/// 独立目录协议；没有组件图或可信 approve 方法。
pub const INTERFACE: &str = "agent.capabilities/v1";
/// 供 MCP 等提供者声明依赖和跨语言绑定。
pub fn contract() -> Contract {
    CapabilityService::contract()
}

/// 已登记候选的可审查描述。
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.capability_candidate", version = 1)]
pub struct Candidate {
    /// 原始显式成员定义。
    pub definition: Definition,
    /// 发布时须精确匹配的版本。
    pub revision: u64,
    /// 可信宿主是否批准该版本。
    pub approved: bool,
}
/// 受管能力目录；外置提供者登记候选，可信Coordinator确认后才参与角色选择。
/// 目录复用宿主Runtime的存活代次，不持有执行器或扩大登记方权限。
#[derive(composition_host::Component)]
pub struct CapabilityService {
    #[input]
    directory: Directory,
    #[input]
    runtime: composition_core::Runtime,
}
#[component_interface(namespace = "agent", name = "capabilities", version = 1)]
impl CapabilityService {
    /// 查询存活提供者并同步撤权；调用方还须按主体筛选，禁止直接发给模型。
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<Candidate>> {
        let status = self.runtime.status().await?;
        let mut state = self.directory.0.borrow_mut();
        for entry in state.entries.values_mut() {
            if let Some(owner) = entry.owner {
                entry.live = status.get(owner.fiber).is_some_and(|fiber| {
                    fiber.epoch == owner.epoch
                        && !fiber.retired
                        && fiber.state == composition_core::FiberState::Active
                });
            }
        }
        Ok(state
            .entries
            .values()
            .filter(|entry| entry.live)
            .map(|entry| Candidate {
                definition: entry.definition.clone(),
                revision: entry.revision,
                approved: entry.approved,
            })
            .collect())
    }
    /// 注册或替换自身候选。旧批准失效，新增工具永远需要可信宿主重新发布。
    /// 回执归真实 caller；其退役同时撤销此候选，旧 undo 保留新版本。
    pub async fn register(
        &self,
        caller: GuestContext,
        definition: Definition,
    ) -> composition_compat::Result<TypedEffect<Result<u64>>> {
        self.snapshot().await?;
        let result = self.stage(caller.identity(), definition);
        let Ok((name, revision)) = result else {
            return Ok(TypedEffect::read(result.map(|(_, revision)| revision)));
        };
        let directory = self.directory.clone();
        let instance = directory.0.borrow().entries[&name].instance;
        Ok(TypedEffect::new(
            Ok(revision),
            Box::new(move |_| {
                Box::pin(async move {
                    let mut state = directory.0.borrow_mut();
                    if state
                        .entries
                        .get(&name)
                        .is_some_and(|entry| entry.instance == instance)
                    {
                        state.entries.get_mut(&name).unwrap().live = false;
                        state.entries.get_mut(&name).unwrap().approved = false;
                    }
                    Ok(())
                })
            }),
        ))
    }
}
impl CapabilityService {
    fn stage(
        &self,
        owner: composition_core::BindingId,
        definition: Definition,
    ) -> Result<(String, u64)> {
        resolver::validate_definition(&definition)?;
        if definition.name.starts_with("builtin.")
            || definition.name.starts_with("user.")
        {
            return Err(Error::Configuration(
                "能力命名空间由可信宿主保留".into(),
            ));
        }
        let mut state = self.directory.0.borrow_mut();
        if let Some(previous) = state.entries.get(&definition.name)
            && previous.live
            && previous.owner != Some(owner)
        {
            return Err(Error::Configuration("能力名称已有其他提供者".into()));
        }
        if state.entries.len() >= 256
            && !state.entries.contains_key(&definition.name)
        {
            return Err(Error::Configuration("能力目录超过256项".into()));
        }
        // 候选也必须是合法图；此临时视图只检查结构，绝不发布批准。
        let mut preview = state.entries.clone();
        preview.insert(
            definition.name.clone(),
            Entry {
                definition: definition.clone(),
                instance: 0,
                revision: 0,
                approved: true,
                live: true,
                owner: Some(owner),
                pending: false,
            },
        );
        for entry in preview.values_mut().filter(|entry| entry.live) {
            entry.approved = true;
        }
        for entry in preview.values().filter(|entry| entry.live) {
            resolver::resolve(
                &preview,
                &[],
                std::slice::from_ref(&entry.definition.name),
            )?;
        }
        state.next = state
            .next
            .checked_add(1)
            .ok_or_else(|| Error::Configuration("能力修订耗尽".into()))?;
        let restored = state
            .restored
            .remove(&definition.name)
            .filter(|grant| grant.definition == definition);
        let revision =
            restored.as_ref().map_or(state.next, |grant| grant.revision);
        let approved = restored.is_some();
        let name = definition.name.clone();
        let instance = state.next;
        state.entries.insert(
            name.clone(),
            Entry {
                instance,
                definition,
                revision,
                approved,
                live: true,
                owner: Some(owner),
                pending: false,
            },
        );
        Ok((name, revision))
    }
}
fn bridge(error: impl std::fmt::Display) -> Error {
    Error::Protocol(format!("能力目录调用失败：{error}"))
}
/// 安装独立目录组件；句柄保留在可信宿主，扩展只获得目录协议。
pub async fn install(
    application: &Application,
    directory: Directory,
) -> Result<()> {
    if let Some(runtime) = &directory.0.borrow().runtime {
        return if runtime.same_instance(&application.runtime()) {
            Ok(())
        } else {
            Err(Error::Configuration("能力目录已绑定其他Runtime".into()))
        };
    }
    application
        .install::<CapabilityService>(CapabilityServiceInputs {
            directory: directory.clone(),
            runtime: application.runtime(),
        })
        .await
        .map_err(bridge)?;
    directory.0.borrow_mut().runtime = Some(application.runtime());
    Ok(())
}
/// 经真实 core 作用域刷新 owner 生命周期，授权和准备前均调用。
pub async fn snapshot(application: &Application) -> Result<Vec<Candidate>> {
    let scope = application
        .scope("capability.snapshot", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = CapabilityServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        client.snapshot().await.map_err(bridge)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}

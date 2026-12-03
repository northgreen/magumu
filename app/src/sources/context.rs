//! 指令装饰器：冻结来源后复用完整原生上下文服务，不另建恢复或压缩管线。
//!
//! 依赖可信来源服务和同一 Application；请求以 Projection 的工作区为准
//! 只增补本次请求的 system/来源元数据，历史、取消与预算权威仍归 ContextService
use super::service::SourceServiceClient;
use composition_compat::{
    ExportObject, GuestContext, ObjectRef, component_interface,
};
use magumu_orchestration::{
    components::{
        context::{
            Compression, ContextService, HistorianWork, HistorySearch,
            Projected, Projection, RecoveryRead,
        },
        control::CancellationService,
    },
    *,
};

#[derive(composition_host::Component)]
/// 完整 context/v6 的指令装饰器；恢复与压缩状态由原生 ContextService 管理
pub struct InstructionContext {
    #[inject]
    sources: SourceServiceClient,
    #[inject]
    skills: super::skills::service::SkillServiceClient,
    #[input]
    application: Application,
    #[input]
    language: String,
}
#[component_interface(namespace = "agent", name = "context", version = 6)]
impl InstructionContext {
    /// 按 Projection 中的冻结工作区选择来源，先固定快照再构建模型上下文
    /// 返回同一快照的 inventory；来源错误在业务 Result 中返回，桥接错误外传
    pub async fn project(
        &self,
        mut input: Projection,
    ) -> composition_compat::Result<Result<Projected>> {
        let inventory = match self.decorate(&mut input).await? {
            Ok(inventory) => inventory,
            Err(error) => return Ok(Err(error)),
        };
        Ok(self.native().project(input).await?.map(|mut output| {
            output.instructions = Some(inventory);
            output
        }))
    }

    /// 外部 Agent 使用同一来源与槽位，但无需本地模型计数或生成。
    pub async fn guidance(
        &self,
        mut input: Projection,
    ) -> composition_compat::Result<Result<String>> {
        match self.decorate(&mut input).await? {
            Ok(_) => self.native().guidance(input),
            Err(error) => Ok(Err(error)),
        }
    }

    /// 将恢复范围原样交给原生服务，保留墓碑及来源授权错误
    pub fn expand(
        &self,
        input: RecoveryRead,
    ) -> composition_compat::Result<RecoveryResult<SourcePage>> {
        self.native().expand(input)
    }

    /// 原样转交历史检索，不触发指令读取或绕过原文可见性
    pub fn search(
        &self,
        input: HistorySearch,
    ) -> composition_compat::Result<Vec<HistoryHit>> {
        self.native().search(input)
    }

    /// 使用原 caller 与取消对象执行 Historian，保留原生服务预算与取消语义
    pub async fn historian(
        &self,
        context: GuestContext,
        input: HistorianWork,
        control: ObjectRef<CancellationService>,
    ) -> composition_compat::Result<Result<Vec<Compartment>>> {
        self.native().historian(context, input, control).await
    }

    /// 使用原 caller 与取消对象执行压缩，保留空摘要、来源删除与取消错误
    pub async fn compress(
        &self,
        context: GuestContext,
        input: Compression,
        control: ObjectRef<CancellationService>,
    ) -> composition_compat::Result<Result<Option<Summary>>> {
        self.native().compress(context, input, control).await
    }
}
impl InstructionContext {
    async fn decorate(
        &self,
        input: &mut Projection,
    ) -> composition_compat::Result<
        Result<magumu_orchestration::instructions::InstructionInventory>,
    > {
        // 工作区与 session 一同冻结；无需全量 Snapshot 或任何可注入的路径文本。
        let scope = magumu_orchestration::instructions::InstructionScope {
            active: input.workspace.clone(),
            workspace: input.workspace.clone(),
        };
        let target = input
            .system
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.model.as_ref())
            .map(|model| super::model_prompts::ModelTarget {
                alias: input.model.clone(),
                model: model.clone(),
            });
        let published = match self
            .sources
            .prompt_snapshot_for(scope, input.role.clone(), target)
            .await?
        {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error.into_agent_error())),
        };
        let snapshot = published.instructions;
        if let Some(role) = published.role {
            input.system.role = role;
        }
        let mut model_sources = Vec::new();
        if let Some(selection) = published.model {
            input.system.model = selection.section.into_iter().collect();
            model_sources = selection.sources;
        }
        // generation/digest属于审计清单，不能随重载观测值改变系统前缀。
        // 真正的指令正文变化仍由物化器签名立即触发新代次。
        let skills =
            match self.skills.snapshot_for(input.workspace.clone()).await? {
                Ok(skills) => skills,
                Err(error) => return Ok(Err(error.into_agent_error())),
            };
        snapshot.apply_to(&mut input.system);
        let skill_text = skills.system();
        input
            .system
            .skills
            .push(magumu_orchestration::InstructionSection {
                source: "app.skills:catalog".into(),
                digest: super::configuration::digest(skill_text.as_bytes()),
                text: skill_text,
            });
        if let Some(runtime) = &mut input.system.runtime {
            runtime.language = self.effective_language().await?;
        }
        let mut inventory = snapshot.inventory_for_prompt(&input.system);
        if !model_sources.is_empty() {
            let position = inventory
                .sources
                .iter()
                .position(|source| source.scope == "model")
                .unwrap_or(input.system.host.len());
            inventory.sources.retain(|source| source.scope != "model");
            inventory.sources.splice(position..position, model_sources);
        }
        Ok(Ok(inventory))
    }
    fn native(&self) -> ContextService {
        ContextService::new(self.application.clone())
    }

    async fn effective_language(&self) -> composition_compat::Result<String> {
        use magumu_tui::localization::{INTERFACE, LocaleServiceClient};
        match self.application.interfaces().describe(INTERFACE) {
            Ok(_) => {}
            Err(composition_compat::Error::UnknownInterface(_)) => {
                return Ok(self.language.clone());
            }
            Err(error) => return Err(error),
        }
        let scope = self
            .application
            .scope("prompt.locale", vec![INTERFACE.into()])
            .await?;
        let result = async {
            let object = scope.require(INTERFACE).await?;
            let client = LocaleServiceClient::new(object, scope.context())?;
            let status = client.status().await?.map_err(|_| {
                composition_compat::Error::ValueType("语言快照无效")
            })?;
            Ok(status.language.as_str().to_owned())
        }
        .await;
        let cleanup = scope.close().await;
        result.and_then(|value| cleanup.map(|_| value))
    }
}

/// 校验完整原生契约后安装装饰器；契约不一致返回 Configuration
/// 装配失败返回 Protocol，已发布快照不会因此重载
pub async fn install(application: &Application) -> Result<()> {
    install_with_runtime(application, "zh-CN".into()).await
}

/// 生产宿主传入已批准来源和有效 headless 配置；UI 存在时逐请求查询其快照。
pub async fn install_with_runtime(
    application: &Application,
    language: String,
) -> Result<()> {
    // 每次装配校验完整契约，防止装饰器覆盖恢复/Historian方法或改变ABI。
    if InstructionContext::contract()
        != magumu_orchestration::components::context::contract()
    {
        return Err(Error::Configuration("指令上下文适配器契约不一致".into()));
    }
    application
        .install::<InstructionContext>(InstructionContextInputs {
            application: application.clone(),
            language,
        })
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instruction_adapter_keeps_complete_context_contract() {
        assert_eq!(
            InstructionContext::contract(),
            magumu_orchestration::components::context::contract()
        );
    }
}

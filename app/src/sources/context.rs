//! 指令装饰器：冻结来源后复用完整原生上下文服务，不另建恢复或压缩管线。
//!
//! 依赖可信来源服务和同一 Application；请求以 Projection 的工作区为准
//! 只增补本次请求的 system/来源元数据，历史、取消与预算权威仍归 ContextService
use super::service::SourceServiceClient;
use composition_compat::{ExportObject, GuestContext, ObjectRef, component_interface};
use magumu_agent::{
    components::{
        context::{
            Compression, ContextService, HistorianWork, HistorySearch, Projected, Projection,
            RecoveryRead,
        },
        control::CancellationService,
    },
    *,
};

#[derive(composition_host::Component)]
/// 完整 context/v4 的指令装饰器；恢复与压缩状态由原生 ContextService 管理
pub struct InstructionContext {
    #[inject]
    sources: SourceServiceClient,
    #[inject]
    skills: super::skills::service::SkillServiceClient,
    #[input]
    application: Application,
}
#[component_interface(namespace = "agent", name = "context", version = 4)]
impl InstructionContext {
    /// 按 Projection 中的冻结工作区选择来源，先固定快照再构建模型上下文
    /// 返回同一快照的 inventory；来源错误在业务 Result 中返回，桥接错误外传
    pub async fn project(
        &self,
        mut input: Projection,
    ) -> composition_compat::Result<Result<Projected>> {
        // 工作区与 session 一同冻结；无需全量 Snapshot 或任何可注入的路径文本。
        let scope = magumu_agent::instructions::InstructionScope {
            active: input.workspace.clone(),
            workspace: input.workspace.clone(),
        };
        let snapshot = match self.sources.instruction_snapshot_for(scope).await? {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error.into_agent_error())),
        };
        // generation/digest属于审计清单，不能随重载观测值改变系统前缀。
        // 真正的指令正文变化仍由物化器签名立即触发新代次。
        let skills = match self.skills.snapshot_for(input.workspace.clone()).await? {
            Ok(skills) => skills,
            Err(error) => return Ok(Err(error.into_agent_error())),
        };
        snapshot.apply_to(&mut input.system);
        let skill_text = skills.system();
        input.system.skills.push(magumu_agent::InstructionSection {
            source: "app.skills:catalog".into(),
            digest: super::configuration::digest(skill_text.as_bytes()),
            text: skill_text,
        });
        let inventory = snapshot.inventory_for_prompt(&input.system);
        Ok(self.native().project(input).await?.map(|mut output| {
            output.instructions = Some(inventory);
            output
        }))
    }

    /// 将恢复范围原样交给原生服务，保留墓碑及来源授权错误
    pub fn expand(
        &self,
        input: RecoveryRead,
    ) -> composition_compat::Result<RecoveryResult<SourcePage>> {
        self.native().expand(input)
    }

    /// 原样转交历史检索，不触发指令读取或绕过原文可见性
    pub fn search(&self, input: HistorySearch) -> composition_compat::Result<Vec<HistoryHit>> {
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
    fn native(&self) -> ContextService {
        ContextService::new(self.application.clone())
    }
}

/// 校验完整原生契约后安装装饰器；契约不一致返回 Configuration
/// 装配失败返回 Protocol，已发布快照不会因此重载
pub async fn install(application: &Application) -> Result<()> {
    // 每次装配校验完整契约，防止装饰器覆盖恢复/Historian方法或改变ABI。
    if InstructionContext::contract() != magumu_agent::components::context::contract() {
        return Err(Error::Configuration("指令上下文适配器契约不一致".into()));
    }
    application
        .install::<InstructionContext>(InstructionContextInputs {
            application: application.clone(),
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
            magumu_agent::components::context::contract()
        );
    }
}

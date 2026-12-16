//! 指令装饰器：冻结来源后复用完整原生上下文服务，不另建恢复或压缩管线。
//!
//! 依赖可信来源服务和同一 Application；请求以 Projection 的工作区为准
//! 只增补本次请求的 system/来源元数据，历史、取消与预算权威仍归 ContextService
use super::service::SourceServiceClient;
use composition_compat::{
    ExportObject, GuestContext, ObjectRef, component_interface,
};
use magumu_run_controller::{
    components::{
        context::{
            Compression, ContextService, HistorianWork, HistorySearch,
            Projected, Projection, RecoveryRead, WindowProjection,
        },
        control::CancellationService,
    },
    *,
};
mod decoration;

#[derive(composition_host::Component)]
/// 完整 context/v8 的指令装饰器；恢复与压缩状态由原生 ContextService 管理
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
#[component_interface(namespace = "agent", name = "context", version = 8)]
impl InstructionContext {
    /// 按 Projection 中的冻结工作区选择来源，先固定快照再构建模型上下文
    /// 返回同一快照的 inventory；来源错误在业务 Result 中返回，桥接错误外传
    pub async fn project(
        &self,
        input: Projection,
    ) -> composition_compat::Result<Result<Projected>> {
        let (input, inventory) = match self.decorate(input).await? {
            Ok(decorated) => decorated,
            Err(error) => return Ok(Err(error)),
        };
        Ok(self.native().project(input).await?.map(|mut output| {
            output.instructions = Some(inventory);
            output
        }))
    }

    /// 装饰有界来源窗口，保留宿主签发的来源及发布凭据。
    pub async fn project_window(
        &self,
        input: WindowProjection,
    ) -> composition_compat::Result<Result<Projected>> {
        let (input, inventory) = match self.decorate(input).await? {
            Ok(decorated) => decorated,
            Err(error) => return Ok(Err(error)),
        };
        Ok(self
            .native()
            .project_window(input)
            .await?
            .map(|mut output| {
                output.instructions = Some(inventory);
                output
            }))
    }

    /// 外部 Agent 使用同一指令来源，无需本地模型计数或生成。
    pub async fn guidance(
        &self,
        input: Projection,
    ) -> composition_compat::Result<Result<String>> {
        match self.decorate(input).await? {
            Ok((input, _)) => self.native().guidance(input),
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
    async fn decorate<T: decoration::ProjectionInput>(
        &self,
        input: T,
    ) -> composition_compat::Result<
        Result<(T, instructions::InstructionInventory)>,
    > {
        let scope = instructions::InstructionScope {
            active: input.workspace().clone(),
            workspace: input.workspace().clone(),
        };
        let target = input
            .system()
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.model.as_ref())
            .map(|model| super::model_prompts::ModelTarget {
                alias: input.model().to_owned(),
                model: model.clone(),
            });
        let result = if let Some(role) = input.role() {
            self.sources
                .prompt_snapshot_for_agent(
                    input.session_id(),
                    scope,
                    Some(role.to_owned()),
                    target,
                )
                .await?
        } else {
            self.sources
                .prompt_snapshot_for(scope, None, target)
                .await?
        };
        let published = match result {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error.into_agent_error())),
        };
        let skills =
            match self.skills.snapshot_for(input.workspace().clone()).await? {
                Ok(skills) => skills,
                Err(error) => return Ok(Err(error.into_agent_error())),
            };
        let language = if input.system().runtime.is_some() {
            Some(self.effective_language().await?)
        } else {
            None
        };
        let work = decoration::Decoration {
            input,
            published,
            skills,
            language,
        };
        let bytes = match work.payload_bytes() {
            Ok(bytes) => bytes,
            Err(error) => return Ok(Err(error)),
        };
        match self
            .application
            .compute()
            .run(bytes, move || Ok(work.apply()))
            .await
        {
            Ok(value) => Ok(value),
            Err(error) => Ok(Err(Error::Compute(error.into()))),
        }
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
        != magumu_run_controller::components::context::contract()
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
            magumu_run_controller::components::context::contract()
        );
    }
}

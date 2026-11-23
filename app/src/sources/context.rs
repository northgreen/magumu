//! 指令装饰器：冻结来源后复用完整原生上下文服务，不另建恢复或压缩管线。
use super::service::SourceServiceClient;
use composition_compat::{ExportObject, GuestContext, ObjectRef, component_interface};
use next_agent::{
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
pub struct InstructionContext {
    #[inject]
    sources: SourceServiceClient,
    #[input]
    application: Application,
}
#[component_interface(namespace = "agent", name = "context", version = 2)]
impl InstructionContext {
    pub async fn project(
        &self,
        mut input: Projection,
    ) -> composition_compat::Result<Result<Projected>> {
        // 工作区与 session 一同冻结；无需全量 Snapshot 或任何可注入的路径文本。
        let scope = next_agent::instructions::InstructionScope {
            active: input.workspace.clone(),
            workspace: input.workspace.clone(),
        };
        let snapshot = match self.sources.instruction_snapshot_for(scope).await? {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error.into_agent_error())),
        };
        input.system = format!(
            "[instruction snapshot generation={} digest={}]\n{}",
            snapshot.generation,
            snapshot.digest,
            snapshot.prompt_for_role(&input.system).assemble()
        );
        Ok(self.native().project(input).await?.map(|mut output| {
            output.instructions = Some(snapshot.inventory());
            output
        }))
    }

    pub fn expand(
        &self,
        input: RecoveryRead,
    ) -> composition_compat::Result<RecoveryResult<SourcePage>> {
        self.native().expand(input)
    }

    pub fn search(&self, input: HistorySearch) -> composition_compat::Result<Vec<HistoryHit>> {
        self.native().search(input)
    }

    pub async fn historian(
        &self,
        context: GuestContext,
        input: HistorianWork,
        control: ObjectRef<CancellationService>,
    ) -> composition_compat::Result<Result<Vec<Compartment>>> {
        self.native().historian(context, input, control).await
    }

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

pub async fn install(application: &Application) -> Result<()> {
    // 每次装配校验完整契约，防止装饰器覆盖恢复/Historian方法或改变ABI。
    if InstructionContext::contract() != next_agent::components::context::contract() {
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
            next_agent::components::context::contract()
        );
    }
}

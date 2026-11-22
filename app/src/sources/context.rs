//! 指令装配适配器：复用公开 ContextBuilder 与原模型计数/取消契约。
//! 快照在 project 入口读取一次，之后的 await 不再访问文件或可变来源。
use super::service::SourceServiceClient;
use composition_compat::{ExportObject, GuestContext, ObjectRef, component_interface};
use next_agent::{
    components::{
        context::{Compression, Projection},
        control::CancellationService,
        control::CancellationServiceClient,
        model,
    },
    *,
};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

/// 装配时创建，Coordinator 启动后绑定；不借用调用者提供的 runtime 文本做路径解析。
#[derive(Clone, Default)]
pub struct ContextBinding(Rc<RefCell<Option<Client>>>);
impl ContextBinding {
    pub fn bind(&self, client: Client) {
        *self.0.borrow_mut() = Some(client);
    }
    async fn workspace(&self, session: Id) -> Result<PathBuf> {
        let client = self
            .0
            .borrow()
            .clone()
            .ok_or_else(|| Error::Configuration("指令上下文尚未绑定 Coordinator".into()))?;
        // TODO: 上下文集成时将工作区放进冻结 Projection，消除整份 Snapshot 的额外克隆。
        // 当前只用可信协调器的结构化身份，不能从 task 可注入的 live 字符串猜路径。
        let snapshot = client.snapshot().await?;
        snapshot
            .agents
            .values()
            .find(|agent| agent.session == session)
            .map(|agent| agent.workspace.clone())
            .ok_or_else(|| Error::Unknown("指令来源对应的 agent session".into()))
    }
}

#[derive(composition_host::Component)]
pub struct InstructionContext {
    #[inject]
    sources: SourceServiceClient,
    #[input]
    application: Application,
    #[input]
    binding: ContextBinding,
}
#[component_interface(namespace = "agent", name = "context", version = 2)]
impl InstructionContext {
    pub async fn project(
        &self,
        mut input: Projection,
    ) -> composition_compat::Result<Result<(Vec<Message>, usize)>> {
        // 完整值的所有权随本次请求移交；reload 不修改正在计数/发送的 messages。
        let workspace = match self.binding.workspace(input.session.id).await {
            Ok(path) => path,
            Err(error) => return Ok(Err(error)),
        };
        let scope = next_agent::instructions::InstructionScope {
            active: workspace.clone().into(),
            workspace: workspace.into(),
        };
        let snapshot = match self.sources.instruction_snapshot_for(scope).await? {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error.into_agent_error())),
        };
        input.system = format!(
            "[instruction snapshot generation={} digest={}]\n{}",
            snapshot.generation,
            snapshot.digest,
            snapshot.system_for_role(&input.system)
        );
        Ok(project(&self.application, input).await)
    }
    pub async fn compress(
        &self,
        context: GuestContext,
        input: Compression,
        control: ObjectRef<CancellationService>,
    ) -> composition_compat::Result<Result<Option<Summary>>> {
        let control = CancellationServiceClient::new(control.object, context)?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let model = model::client(self.application.clone(), &input.model);
        let pending = input.builder.compress_with_output_limit(
            &input.session,
            model,
            cancel.clone(),
            input.output_limit,
        );
        tokio::pin!(pending);
        let result = tokio::select! {
            result = &mut pending => result,
            _ = control.wait() => {
                cancel.cancel();
                pending.await
            }
        };
        Ok(result)
    }
}
async fn project(application: &Application, input: Projection) -> Result<(Vec<Message>, usize)> {
    let (messages, estimate) = input.builder.build(
        &input.session,
        &input.system,
        &input.live,
        &input.tools,
        &DemoModel,
    )?;
    let measured = count(
        application,
        &input.model,
        TokenInput::Messages(messages.clone()),
    )
    .await?
    .saturating_add(count(application, &input.model, TokenInput::Tools(input.tools)).await?);
    let tokens = estimate.max(measured);
    if tokens > input.builder.budget()? {
        return Err(Error::ContextBudgetExceeded);
    }
    Ok((messages, tokens))
}
async fn count(application: &Application, alias: &str, input: TokenInput) -> Result<usize> {
    let descriptor = model::contract(alias);
    let key = descriptor.interface.key();
    let scope = application
        .scope("instructions.model_count", vec![key.clone()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(&key).await.map_err(bridge)?;
        let client =
            model::ModelServiceClient::new_at(object, scope.context(), descriptor.interface)
                .map_err(bridge)?;
        usize::try_from(client.tokens(input).await.map_err(bridge)?)
            .map_err(|_| Error::ContextBudgetExceeded)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
pub async fn install(application: &Application) -> Result<ContextBinding> {
    // 固定协议检查保证装配装饰器不会悄悄改变原上下文调用 ABI。
    if InstructionContext::contract() != next_agent::components::context::contract() {
        return Err(Error::Configuration("指令上下文适配器契约不一致".into()));
    }
    let binding = ContextBinding::default();
    application
        .install::<InstructionContext>(InstructionContextInputs {
            application: application.clone(),
            binding: binding.clone(),
        })
        .await
        .map_err(bridge)?;
    Ok(binding)
}

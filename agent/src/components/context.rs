use crate::*;
use composition_compat::{Contract, ExportObject, GuestContext, ObjectRef, component_interface};

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_context_rejects_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "context".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "project".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::String,
                    },
                ),
                (
                    "compress".into(),
                    Method {
                        arguments: vec![
                            Shape::String,
                            Shape::Object(InterfaceId {
                                namespace: "agent".into(),
                                name: "cancellation".into(),
                                major: 1,
                            }),
                        ],
                        output: Shape::String,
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

pub const INTERFACE: &str = "agent.context/v2";
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_projection", version = 1)]
pub struct Projection {
    /// 协调器在 Prepare 时冻结的可信工作区；不能从 live 文本反推路径。
    pub workspace: crate::protocol::PathValue,
    pub session: Session,
    pub builder: ContextBuilder,
    pub system: String,
    pub live: String,
    pub tools: Vec<ToolSpec>,
    pub model: String,
}
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_projected", version = 1)]
pub struct Projected {
    pub messages: Vec<Message>,
    pub tokens: usize,
    pub instructions: Option<crate::instructions::InstructionInventory>,
}
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_compression", version = 1)]
pub struct Compression {
    pub output_limit: Option<usize>,
    pub session: Session,
    pub builder: ContextBuilder,
    pub model: String,
}
/// 输入是调用者已经授权的不可变快照；服务不自行读取其他会话或存储。
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_recovery_read", version = 1)]
pub struct RecoveryRead {
    pub session: Session,
    pub source: SourceRef,
    pub offset: usize,
    pub limit: usize,
}

#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_history_search", version = 1)]
pub struct HistorySearch {
    pub session: Session,
    pub query: String,
    pub limit: usize,
}

#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_historian", version = 1)]
pub struct HistorianWork {
    pub plan: HistorianPlan,
    pub builder: ContextBuilder,
    pub model: String,
}
pub fn contract() -> Contract {
    ContextService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("上下文组件调用失败：{error}"))
}
#[derive(composition_host::Component)]
pub struct ContextService {
    #[input]
    application: Application,
}
impl ContextService {
    /// 宿主装饰默认上下文时复用完整恢复、Historian、计数及取消行为。
    pub fn new(application: Application) -> Self {
        Self { application }
    }
}
#[component_interface(namespace = "agent", name = "context", version = 2)]
impl ContextService {
    /// 可替换生成器，费用准入在宿主；请求沿当前Run/维护job的受管作用域。
    pub async fn historian(
        &self,
        context: GuestContext,
        input: HistorianWork,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<Result<Vec<Compartment>>> {
        let control = super::control::CancellationServiceClient::new(control.object, context)?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let model = super::model::client(self.application.clone(), &input.model);
        let pending = generate_compartments(input.plan, input.builder, model, cancel.clone());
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

    pub fn expand(
        &self,
        input: RecoveryRead,
    ) -> composition_compat::Result<RecoveryResult<SourcePage>> {
        Ok(input.session.recovery.expand(
            &input.session.messages,
            &input.source,
            input.offset,
            input.limit,
        ))
    }

    pub fn search(&self, input: HistorySearch) -> composition_compat::Result<Vec<HistoryHit>> {
        Ok(input
            .session
            .recovery
            .search(&input.session.messages, &input.query, input.limit))
    }

    pub async fn project(
        &self,
        input: Projection,
    ) -> composition_compat::Result<Result<Projected>> {
        Ok(project_native(&self.application, input).await)
    }
    pub async fn compress(
        &self,
        context: GuestContext,
        input: Compression,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<Result<Option<Summary>>> {
        let control = super::control::CancellationServiceClient::new(control.object, context)?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let model = super::model::client(self.application.clone(), &input.model);
        let pending = input.builder.compress_with_limit(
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
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("上下文契约不匹配".into()));
        }
        return Ok(());
    }
    application
        .install::<ContextService>(ContextServiceInputs {
            application: application.clone(),
        })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(crate) async fn compress(
    application: &Application,
    input: Compression,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Option<Summary>> {
    let scope = application
        .scope("context.compression", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let (control, guard) =
        super::control::export(&application.executor(), scope.context(), &cancel)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context()).map_err(bridge)?;
        let control = ObjectRef::new(control).map_err(bridge)?;
        client.compress(input, control).await.map_err(bridge)?
    }
    .await;
    guard.0.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
/// 显式维护调用，不隐式启动定时后台或绕过共享模型配额。
pub async fn historian(
    application: &Application,
    input: HistorianWork,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Vec<Compartment>> {
    let scope = application
        .scope("context.historian", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let (control, guard) =
        super::control::export(&application.executor(), scope.context(), &cancel)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context()).map_err(bridge)?;
        client
            .historian(input, ObjectRef::new(control).map_err(bridge)?)
            .await
            .map_err(bridge)?
    }
    .await;
    guard.0.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
async fn project_native(application: &Application, input: Projection) -> Result<Projected> {
    // 保留UTF-8字节保守预算；提供者计数更大时采用实际值，不能放松硬预算
    let (messages, estimate) = input.builder.build(
        &input.session,
        &input.system,
        &input.live,
        &input.tools,
        &DemoModel,
    )?;
    let measured = super::model::count(
        application,
        &input.model,
        TokenInput::Messages(messages.clone()),
    )
    .await?
    .saturating_add(
        super::model::count(application, &input.model, TokenInput::Tools(input.tools)).await?,
    );
    let tokens = estimate.max(measured);
    if tokens > input.builder.budget()? {
        return Err(Error::ContextBudgetExceeded);
    }
    Ok(Projected {
        messages,
        tokens,
        instructions: None,
    })
}
pub(crate) async fn project(application: &Application, input: Projection) -> Result<Projected> {
    let scope = application
        .scope("context.projection", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context()).map_err(bridge)?;
        client.project(input).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}

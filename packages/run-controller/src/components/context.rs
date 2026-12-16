//! 受管上下文服务：已授权不可变输入进入，投影/恢复/摘要结果返回协调器提交
//! 生成沿共享模型配额和取消作用域，服务不自行打开其他会话或后台定时器
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, ObjectRef, component_interface,
};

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

/// 上下文管线的固定接口身份
pub const INTERFACE: &str = "agent.context/v8";
/// 单次模型视图构造输入，由协调器冻结并授权
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_projection", version = 4)]
pub struct Projection {
    /// 显式交互角色身份；独立投影省略后保留传入的角色层。
    pub role: Option<String>,
    /// 协调器在 Prepare 时冻结的可信工作区；不能从 live 文本反推路径。
    pub workspace: crate::protocol::PathValue,
    /// 已授权不可变会话快照
    pub session: Session,
    /// 本次硬预算和预留
    pub builder: ContextBuilder,
    /// 已分层冻结的交互规则；公共规范与角色来源独立，禁止二次注入。
    pub system: PromptInstructions,
    /// 当前任务/邮件等运行数据，不是新系统规则
    pub live: String,
    /// 角色过滤后的工具快照
    pub tools: Vec<ToolSpec>,
    /// 共享配额的模型别名
    pub model: String,
}
impl Projection {
    /// 计算纯投影输入的拥有型容量，保留容器预留空间。
    pub fn compute_payload_bytes(&self) -> Result<usize> {
        Ok(crate::compute_payload::capacity(self))
    }
}
/// 摘要覆盖下冷折叠所需的完整历史元数据。
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.context_cold_fold", version = 1)]
pub struct ColdFold {
    /// 已验证的摘要正文与绝对坐标边界。
    pub summary: magumu_context::SummarizedProjection,
    /// 完整历史的摘要数量。
    pub summaries_count: usize,
    /// 完整历史的区隔数量。
    pub compartments_count: usize,
    /// 进入冷折叠的确定原因。
    pub reason: MaterializationReason,
}

/// 有界上下文输入；只携实际加载的来源片段。
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_window_projection", version = 2)]
pub struct WindowProjection {
    /// 冻结的交互角色。
    pub role: Option<String>,
    /// 冻结的可信工作区。
    pub workspace: crate::protocol::PathValue,
    /// 真实来源片段、宿主覆盖及发布读集。
    pub work: magumu_session_api::source_work::OwnedSourceWindow,
    /// None replays a cached baseline; Some folds summary-selected history.
    pub cold_fold: Option<ColdFold>,
    /// 当前提供者重放域；来源核验后再过滤派生请求。
    pub replay_domain: Option<String>,
    /// 本次硬预算及预留。
    pub builder: ContextBuilder,
    /// 已冻结的分层指令。
    pub system: PromptInstructions,
    /// 当前运行数据。
    pub live: String,
    /// 权限过滤后的模型工具。
    pub tools: Vec<ToolSpec>,
    /// 实际模型身份。
    pub model: String,
}
impl WindowProjection {
    /// 只计量实际拥有的片段及元数据容量。
    pub fn compute_payload_bytes(&self) -> Result<usize> {
        Ok(crate::compute_payload::capacity(self))
    }
}
/// 构造完成的模型视图；发布前仍须核对 session/agent/lease 修订
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_projected", version = 2)]
pub struct Projected {
    /// 默认投影器返回的物化候选；外部实现可明确不使用此机制。
    pub materialization: Option<ContextMaterialization>,
    /// 保留完整工具配对的投影消息
    pub messages: Vec<Message>,
    /// 保守估算与提供者计数取较大值
    pub tokens: usize,
    /// 本次同代次冻结的指令清单
    pub instructions: Option<crate::instructions::InstructionInventory>,
}
/// 一次显式摘要生成输入，不包含发布权限
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_compression", version = 3)]
pub struct Compression {
    /// 当前真实 Run 的费用归属；独立维护调用为空。
    pub audit: Option<crate::network_audit::Correlation>,
    /// 任务限定推理策略；只覆盖本次调用。
    pub thinking: Option<magumu_knowledge::Thinking>,
    /// Provider 最终请求输出上限
    pub output_limit: Option<usize>,
    /// 已授权不可变会话
    pub session: Session,
    /// 本次压缩预算
    pub builder: ContextBuilder,
    /// 共享模型能力别名
    pub model: String,
}
/// 输入是调用者已经授权的不可变快照；服务不自行读取其他会话或存储。
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_recovery_read", version = 1)]
pub struct RecoveryRead {
    /// 已授权不可变会话，不自行读取其他会话
    pub session: Session,
    /// 精确原文锚点
    pub source: SourceRef,
    /// Unicode 标量起始偏移
    pub offset: usize,
    /// 字符页上限，1..=8192
    pub limit: usize,
}

/// 已授权会话中的本地历史字面查询
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_history_search", version = 1)]
pub struct HistorySearch {
    /// 查询已退出模型投影的这份会话
    pub session: Session,
    /// 不区分大小写的字面文本
    pub query: String,
    /// 最多返回 50 条
    pub limit: usize,
}

/// 显式多层摘要工作，不隐式安装后台定时器
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.context_historian", version = 2)]
pub struct HistorianWork {
    /// 任务限定推理策略；只覆盖本次调用。
    pub thinking: Option<magumu_knowledge::Thinking>,
    /// 闭合来源、代次及层预算
    pub plan: HistorianPlan,
    /// 输入硬预算与输出预留
    pub builder: ContextBuilder,
    /// 共享配额的模型别名
    pub model: String,
}
/// 返回固定上下文服务契约，不包含原生引用或 JSON 文本封包
pub fn contract() -> Contract {
    ContextService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("上下文组件调用失败：{error}"))
}
/// 默认上下文实现，耗时模型调用在协调器之外等待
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
#[component_interface(namespace = "agent", name = "context", version = 8)]
impl ContextService {
    /// 外部执行复用同一分层正文与尾部数据，无需调用模型计数。
    pub fn guidance(
        &self,
        input: Projection,
    ) -> composition_compat::Result<Result<String>> {
        Ok(Ok([
            input.system.assemble(),
            input.system.render_runtime(&input.live),
        ]
        .join("\n\n")))
    }

    /// 可替换生成器，费用准入在宿主；请求沿当前Run/维护job的受管作用域。
    pub async fn historian(
        &self,
        context: GuestContext,
        input: HistorianWork,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<Result<Vec<Compartment>>> {
        let control = super::control::CancellationServiceClient::new(
            control.object,
            context,
        )?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let model =
            task_model(&self.application, &input.model, input.thinking, None);
        let pending = generate_compartments(
            input.plan,
            input.builder,
            model,
            cancel.clone(),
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

    /// 精确分页读取已授权会话，内层保留墓碑/身份/页边界 RecoveryError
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

    /// 本地检索已退出投影且仍有效的来源，不自行扩张会话权限
    pub fn search(
        &self,
        input: HistorySearch,
    ) -> composition_compat::Result<Vec<HistoryHit>> {
        Ok(input.session.recovery.search(
            &input.session.messages,
            &input.query,
            input.limit,
        ))
    }

    /// 构造硬预算内的模型投影，含真实模型计数；不修改原文或提交快照
    pub async fn project(
        &self,
        input: Projection,
    ) -> composition_compat::Result<Result<Projected>> {
        Ok(project_native(&self.application, input).await)
    }
    /// 重放宿主签发的来源窗口，沿原模型服务计数及计算配额执行。
    pub async fn project_window(
        &self,
        input: WindowProjection,
    ) -> composition_compat::Result<Result<Projected>> {
        Ok(native_projection::project_window(&self.application, input).await)
    }
    /// 在 context 的调用作用域生成摘要候选；取消先传播再等待原模型收尾
    ///
    /// 共享模型请求配额，内层保留预算/模型/取消错误，发布权仍在协调器
    pub async fn compress(
        &self,
        context: GuestContext,
        input: Compression,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<Result<Option<Summary>>> {
        let control = super::control::CancellationServiceClient::new(
            control.object,
            context,
        )?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let model = task_model(
            &self.application,
            &input.model,
            input.thinking,
            input.audit,
        );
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
        if previous.fingerprint().map_err(bridge)?
            != contract().fingerprint().map_err(bridge)?
        {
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
    let (control, guard) = super::control::export(
        &application.executor(),
        scope.context(),
        &cancel,
    )?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context())
            .map_err(bridge)?;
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
    let (control, guard) = super::control::export(
        &application.executor(),
        scope.context(),
        &cancel,
    )?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context())
            .map_err(bridge)?;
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
/// 每个候选重新生成完整层组；失败候选的部分层永不发布。
pub(crate) async fn historian_routed(
    application: &Application,
    plan: HistorianPlan,
    models: Vec<(String, ContextBuilder, Option<usize>)>,
    thinking: Option<magumu_knowledge::Thinking>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Vec<Compartment>> {
    let mut first_error = None;
    for (model, builder, output_limit) in models {
        let mut plan = plan.clone();
        let cap = output_limit.unwrap_or(builder.output_reserve);
        for budget in &mut plan.layer_budgets {
            *budget = (*budget).min(cap);
        }
        let work = HistorianWork {
            thinking: thinking.clone(),
            plan,
            builder,
            model,
        };
        match historian(application, work, cancel.clone()).await {
            Ok(value) => return Ok(value),
            Err(error) if retry_task_model(&error) => {
                first_error.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    let no_model = || Error::Configuration("Historian模型候选为空".into());
    Err(first_error.unwrap_or_else(no_model))
}

/// 仅生成失败允许显式回退；授权、预算、协议与取消保留原类型。
pub(crate) fn retry_task_model(error: &Error) -> bool {
    if let Error::ProviderExhausted {
        failures,
        published: false,
    } = error
    {
        return failures.last().is_some_and(|failure| {
            matches!(failure.kind.as_str(), "ModelTimeout" | "ModelTransport")
                || matches!(failure.status, Some(408 | 429 | 500..=599))
        });
    }
    matches!(
        error,
        Error::Model(_)
            | Error::ModelIncomplete { .. }
            | Error::ModelTransport { .. }
            | Error::ModelTimeout { .. }
            | Error::ModelHttp {
                status: 500..=599,
                ..
            }
            | Error::ModelHttp {
                status: 408 | 429,
                ..
            }
    )
}

struct TaskModelClient {
    audit: Option<crate::network_audit::Correlation>,
    inner: std::rc::Rc<dyn Model>,
    thinking: Option<magumu_knowledge::Thinking>,
}
impl Model for TaskModelClient {
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        self.inner.estimate(input)
    }
    fn generate(
        &self,
        mut request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        request.thinking = self.thinking.clone();
        request.audit = self.audit.clone();
        self.inner.generate(request, events, cancel)
    }
    fn tokens(&self, text: &str) -> usize {
        self.inner.tokens(text)
    }
}
pub(crate) fn task_model(
    application: &Application,
    name: &str,
    thinking: Option<magumu_knowledge::Thinking>,
    audit: Option<crate::network_audit::Correlation>,
) -> std::rc::Rc<dyn Model> {
    // 装饰受管客户端，仅修改任务策略；配额、取消、caller和owner保持原路径。
    std::rc::Rc::new(TaskModelClient {
        inner: super::model::client(application.clone(), name),
        thinking,
        audit,
    })
}
async fn project_native(
    application: &Application,
    input: Projection,
) -> Result<Projected> {
    native_projection::project(application, input).await
}
#[path = "context_projection.rs"]
mod native_projection;
#[cfg(test)]
pub(crate) use native_projection::materialize_cold;
pub(crate) async fn project_window(
    application: &Application,
    input: WindowProjection,
) -> Result<Projected> {
    let scope = application
        .scope("context.window_projection", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        client.project_window(input).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}
pub(crate) async fn project(
    application: &Application,
    input: Projection,
) -> Result<Projected> {
    let scope = application
        .scope("context.projection", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        client.project(input).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}

/// 外部完整 Agent 使用受管上下文服务，只取得指导正文而不调用生成。
pub(crate) async fn guidance(
    application: &Application,
    input: Projection,
) -> Result<String> {
    let scope = application
        .scope("context.guidance", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = ContextServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        client.guidance(input).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}

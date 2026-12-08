//! 宏生成可移植受管服务；闭包只在各自二进制内部存放。
use crate::content::{Call, ImageRef, ToolOutput};
use crate::execution::*;
use crate::facts::{Cursor, Fact, Receipt, Sequence};
use crate::model::{ModelEvent, Request, ToolDefinition};
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ComponentValue, LocalFuture, PortableValue};
use composition_compat::{Result, component_interface};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

/// LocalSet 内的受管服务处理器，显式接收调用上下文和输入。
/// 外层结果表达分派或运行时失败，内层结果保留领域失败信封。
pub type Handler<I, O> =
    Rc<dyn Fn(CallContext, I) -> LocalFuture<Result<CallResult<O>>>>;

/// 只读附件能力；实现按 digest 读取并核对元数据，source 仅作标签。
pub struct AttachmentReader(pub Handler<ImageRef, composition_compat::Bytes>);
#[component_interface(
    namespace = "agent.kernel",
    name = "attachment_reader",
    version = 1,
    portable
)]
impl AttachmentReader {
    /// 通过已授予的能力读取图片编码字节，并校验结果长度与引用元数据一致。
    /// 内容地址及其他元数据的核对由读取提供者负责。
    pub async fn read(
        &self,
        ctx: CallContext,
        image: ImageRef,
    ) -> Result<CallResult<composition_compat::Bytes>> {
        let expected = image.bytes;
        let bytes = match (self.0)(ctx, image).await? {
            Ok(bytes) => bytes,
            Err(error) => return Ok(Err(error)),
        };
        if bytes.0.len() as u64 != expected {
            return Ok(Err(CallFailure::kernel(
                FailureKind::Contract,
                "attachment_bytes",
                "附件编码长度与内容地址元数据失配",
            )));
        }
        Ok(Ok(bytes))
    }
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.control", version = 1)]
/// 可跨组件传递的执行控制能力，支持观察状态、订阅取消及请求强取消。
pub struct Control {
    /// 受管控制服务引用；实际权限和生命周期由 core 校验。
    pub signal: ServiceRef<Signal>,
}

/// 本地持有者可直接触发 token，提供者通过受管 status 观察。
#[derive(Clone, Default)]
pub struct Signal {
    /// 停止新增准入的本地信号；已接受工作继续协作完成。
    pub stop: CancellationToken,
    /// 强取消的本地信号；已接受工作须协作取消并完成排空。
    pub cancel: CancellationToken,
}
#[component_interface(
    namespace = "agent.kernel",
    name = "control",
    version = 1,
    portable
)]
impl Signal {
    /// 读取即时控制状态；强取消优先于停止新增准入。
    pub fn status(&self) -> Result<ControlState> {
        Ok(if self.cancel.is_cancelled() {
            ControlState::Cancel
        } else if self.stop.is_cancelled() {
            ControlState::Stop
        } else {
            ControlState::Running
        })
    }
    /// 触发强取消信号；调用返回仅表示信号已发出，排空由执行者负责。
    pub fn request_cancel(&self) -> Result<()> {
        self.cancel.cancel();
        Ok(())
    }
    /// 每次订阅独立释放，正常完成也能排空已接受的等待调用。
    pub fn subscribe(
        &self,
        ctx: CallContext,
    ) -> Result<ServiceRef<Cancellation>> {
        ServiceRef::new(ctx.publish(Rc::new(Cancellation {
            cancelled: self.cancel.clone(),
            released: CancellationToken::new(),
        }))?)
    }
}
/// 一次独立的受管取消订阅，可在正常完成时释放等待。
pub struct Cancellation {
    cancelled: CancellationToken,
    released: CancellationToken,
}
#[component_interface(
    namespace = "agent.kernel",
    name = "cancellation",
    version = 1,
    portable
)]
impl Cancellation {
    /// true 表示强取消，false 表示订阅拥有者完成并释放等待。
    pub async fn wait(&self) -> Result<bool> {
        tokio::select! {
            biased;
            _ = self.cancelled.cancelled() => Ok(true),
            _ = self.released.cancelled() => Ok(false),
        }
    }
    /// 结束本订阅的等待，保持执行取消信号原状；调用者随后应收齐等待回执。
    pub fn release(&self) -> Result<()> {
        self.released.cancel();
        Ok(())
    }
}
impl Control {
    /// 等待方在正常完成时 release，并 await 已接受的 wait 回执后再退出。
    pub async fn subscribe(
        &self,
        ctx: &CallContext,
    ) -> Result<CancellationClient> {
        let subscription =
            SignalClient::new(self.signal.object.clone(), ctx.clone())?
                .subscribe()
                .await?;
        CancellationClient::new(subscription.object, ctx.clone())
    }
    /// 经给定受管上下文读取实时状态，保留停止与强取消的区别。
    pub async fn status(&self, ctx: &CallContext) -> Result<ControlState> {
        SignalClient::new(self.signal.object.clone(), ctx.clone())?
            .status()
            .await
    }
    /// 经受管控制服务请求强取消；工作调用仍须等待协作排空。
    pub async fn cancel(&self, ctx: &CallContext) -> Result<()> {
        SignalClient::new(self.signal.object.clone(), ctx.clone())?
            .request_cancel()
            .await
    }
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.services", version = 1)]
/// 一次执行所需的轮次准备、事实权威与展示反馈能力。
pub struct Services {
    /// 按已确认游标准备下一轮，或声明执行完成。
    pub turns: ServiceRef<TurnSource>,
    /// 签发事实序号并确认副作用准入屏障的权威。
    pub facts: ServiceRef<Facts>,
    /// 接收正文增量、工具进度与等待阶段的展示事件服务。
    pub events: ServiceRef<Events>,
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_binding", version = 1)]
/// 将本轮公开的工具定义绑定到特定代次的受管执行器。
pub struct ToolBinding {
    /// 向模型展示的定义，须与请求工具列表逐项一致。
    pub definition: ToolDefinition,
    /// 非空的工具绑定代次，随批次传给准备服务以核对目标身份。
    pub generation: String,
    /// 此工具被调用时，要求整个批次按原序串行执行。
    pub serial: bool,
    /// 校验调用并返回已准备执行能力的受管服务。
    pub executor: ServiceRef<ToolExecutor>,
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.prepared_turn", version = 1)]
/// 轮次来源完成选择后的模型请求和受管执行绑定。
pub struct PreparedTurn {
    /// 即将记录并确认的中立模型请求。
    pub request: Request,
    /// 接受请求并通过观察器返回生成事件的模型服务。
    pub model: ServiceRef<Model>,
    /// 与请求工具定义同序对应的绑定，工具名称须唯一。
    pub tools: Vec<ToolBinding>,
    /// 强制此轮全部工具按原序串行执行；准备阶段始终顺序进行。
    pub serial: bool,
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.next_turn", version = 1)]
/// 轮次来源对已确认游标作出的下一步决定。
pub enum NextTurn {
    /// 已选定请求、模型及工具绑定，交由内核记录确认后准入。
    Request(Box<PreparedTurn>),
    /// 声明执行正常完成，内核随后排空并记录最终事实。
    Finish,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.batch_ref", version = 1)]
/// 工具准备阶段收到的批次身份、完整调用集及当前绑定代次。
pub struct BatchRef {
    /// 整批调用所属的稳定执行身份。
    pub execution: ExecutionId,
    /// 产生此批调用的零基模型轮次。
    pub turn: u64,
    /// 同一助手消息提出的全部调用，保留模型原序。
    pub calls: Vec<Call>,
    /// 当前被准备工具的绑定代次，来自其 ToolBinding。
    pub generation: String,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.event", version = 1)]
/// 面向观察者的即时反馈；完成事实由独立 Facts 能力确认。
pub enum Event {
    /// 模型正文的新到达片段。
    Delta {
        /// 产生正文的执行身份。
        execution: ExecutionId,
        /// 仅本次新增的正文，接收者可按顺序追加。
        text: String,
    },
    /// 工具执行期间的进度说明。
    Progress {
        /// 正在报告进度的工具调用身份。
        invocation: InvocationId,
        /// 面向使用者的进度文本。
        message: String,
    },
    /// 执行进入准备、模型生成或工具处理等等待阶段。
    Waiting {
        /// 正在等待的执行身份。
        execution: ExecutionId,
        /// 阶段标签；内核使用 `prepare`、`model` 和 `tools`。
        phase: String,
    },
}

/// 提供者通过此能力返回增量；生成返回后内核封闭观察器。
pub struct Observer(pub Handler<ModelEvent, ()>);
#[component_interface(
    namespace = "agent.kernel",
    name = "observer",
    version = 1,
    portable
)]
impl Observer {
    /// 受管提交一个生成事件并等待接收结果，向提供者施加背压。
    /// 提供者应按顺序等待事件回执，并在生成返回前排空观察调用。
    pub async fn emit(
        &self,
        ctx: CallContext,
        event: ModelEvent,
    ) -> Result<CallResult<()>> {
        (self.0)(ctx, event).await
    }
}

/// 接收即时展示反馈的受管服务，失败可沿执行控制链传播。
pub struct Events(pub Handler<Event, ()>);
#[component_interface(
    namespace = "agent.kernel",
    name = "events",
    version = 1,
    portable
)]
impl Events {
    /// 提交一条反馈并等待接收方处理，保留明确的领域失败结果。
    pub async fn publish(
        &self,
        ctx: CallContext,
        event: Event,
    ) -> Result<CallResult<()>> {
        (self.0)(ctx, event).await
    }
}

/// 根据已确认历史选择上下文、模型和工具集的轮次准备能力。
pub struct TurnSource(pub Handler<(Cursor, Control), NextTurn>);
#[component_interface(
    namespace = "agent.kernel",
    name = "turn_source",
    version = 1,
    portable
)]
impl TurnSource {
    /// 用已确认游标准备下一轮，或声明完成；准备过程须观察执行控制状态。
    pub async fn next(
        &self,
        ctx: CallContext,
        cursor: Cursor,
        control: Control,
    ) -> Result<CallResult<NextTurn>> {
        (self.0)(ctx, (cursor, control)).await
    }
}

/// 执行事实的记录与确认权威；确认回执构成后续副作用的准入屏障。
pub struct Facts {
    /// 接受事实并签发同一所有者代次内的序号。
    pub record: Handler<Fact, Sequence>,
    /// 确认已签发序号，返回覆盖该序号的包含式上界。
    pub confirm: Handler<Sequence, Receipt>,
}
#[component_interface(
    namespace = "agent.kernel",
    name = "facts",
    version = 1,
    portable
)]
impl Facts {
    /// 记录完成事实并取得签发序号；后续仍须确认才能越过准入屏障。
    pub async fn record(
        &self,
        ctx: CallContext,
        fact: Fact,
    ) -> Result<CallResult<Sequence>> {
        (self.record)(ctx, fact).await
    }
    /// 确认所请求的事实序号，回执须匹配其代次、执行身份并覆盖序位。
    pub async fn confirm(
        &self,
        ctx: CallContext,
        sequence: Sequence,
    ) -> Result<CallResult<Receipt>> {
        (self.confirm)(ctx, sequence).await
    }
}

/// 生成处理器输入，依次为中立请求、事件观察能力和执行控制能力。
pub type Generate = (Request, ServiceRef<Observer>, Control);
/// 通过受管观察器输出事件，并负责生成及观察调用排空的模型能力。
pub struct Model(pub Handler<Generate, ()>);
#[component_interface(
    namespace = "agent.kernel",
    name = "model",
    version = 1,
    portable
)]
impl Model {
    /// 返回时须排空已接受生成及其观察调用，取消沿 Control 协作传播。
    pub async fn generate(
        &self,
        ctx: CallContext,
        request: Request,
        observer: ServiceRef<Observer>,
        control: Control,
    ) -> Result<CallResult<()>> {
        (self.0)(ctx, (request, observer, control)).await
    }
}

/// 顺序准备工具调用的受管能力，将批次校验与实际执行分成两个阶段。
pub struct ToolExecutor(
    pub Handler<(BatchRef, Call, Control), ServiceRef<PreparedCall>>,
);
#[component_interface(
    namespace = "agent.kernel",
    name = "tool_executor",
    version = 1,
    portable
)]
impl ToolExecutor {
    /// 根据完整批次、当前调用和绑定代次准备执行能力。
    /// 返回能力供内核再次检查准入后调用；准备失败仍会生成配对回复。
    pub async fn prepare(
        &self,
        ctx: CallContext,
        batch: BatchRef,
        call: Call,
        control: Control,
    ) -> Result<CallResult<ServiceRef<PreparedCall>>> {
        (self.0)(ctx, (batch, call, control)).await
    }
}

/// 已准备调用的执行输入，依次为进度事件能力和协作取消能力。
pub type Execute = (ServiceRef<Events>, Control);
/// 经过准备阶段后授予的工具执行能力，返回前负责副作用排空。
pub struct PreparedCall(pub Handler<Execute, ToolOutput>);
#[component_interface(
    namespace = "agent.kernel",
    name = "prepared_call",
    version = 1,
    portable
)]
impl PreparedCall {
    /// 返回时须排空所有副作用，进度通过受管事件能力反馈。
    pub async fn execute(
        &self,
        ctx: CallContext,
        observer: ServiceRef<Events>,
        control: Control,
    ) -> Result<CallResult<ToolOutput>> {
        (self.0)(ctx, (observer, control)).await
    }
}

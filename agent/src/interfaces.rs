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
pub struct Control {
    pub signal: ServiceRef<Signal>,
}

/// 本地持有者可直接触发 token，提供者通过受管 status 观察。
#[derive(Clone, Default)]
pub struct Signal {
    pub stop: CancellationToken,
    pub cancel: CancellationToken,
}
#[component_interface(
    namespace = "agent.kernel",
    name = "control",
    version = 1,
    portable
)]
impl Signal {
    pub fn status(&self) -> Result<ControlState> {
        Ok(if self.cancel.is_cancelled() {
            ControlState::Cancel
        } else if self.stop.is_cancelled() {
            ControlState::Stop
        } else {
            ControlState::Running
        })
    }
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
    pub async fn status(&self, ctx: &CallContext) -> Result<ControlState> {
        SignalClient::new(self.signal.object.clone(), ctx.clone())?
            .status()
            .await
    }
    pub async fn cancel(&self, ctx: &CallContext) -> Result<()> {
        SignalClient::new(self.signal.object.clone(), ctx.clone())?
            .request_cancel()
            .await
    }
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.services", version = 1)]
pub struct Services {
    pub turns: ServiceRef<TurnSource>,
    pub facts: ServiceRef<Facts>,
    pub events: ServiceRef<Events>,
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_binding", version = 1)]
pub struct ToolBinding {
    pub definition: ToolDefinition,
    pub generation: String,
    pub serial: bool,
    pub executor: ServiceRef<ToolExecutor>,
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.prepared_turn", version = 1)]
pub struct PreparedTurn {
    pub request: Request,
    pub model: ServiceRef<Model>,
    pub tools: Vec<ToolBinding>,
    pub serial: bool,
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.next_turn", version = 1)]
pub enum NextTurn {
    Request(Box<PreparedTurn>),
    Finish,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.batch_ref", version = 1)]
pub struct BatchRef {
    pub execution: ExecutionId,
    pub turn: u64,
    pub calls: Vec<Call>,
    pub generation: String,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.event", version = 1)]
pub enum Event {
    Delta {
        execution: ExecutionId,
        text: String,
    },
    Progress {
        invocation: InvocationId,
        message: String,
    },
    Waiting {
        execution: ExecutionId,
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
    pub async fn emit(
        &self,
        ctx: CallContext,
        event: ModelEvent,
    ) -> Result<CallResult<()>> {
        (self.0)(ctx, event).await
    }
}

pub struct Events(pub Handler<Event, ()>);
#[component_interface(
    namespace = "agent.kernel",
    name = "events",
    version = 1,
    portable
)]
impl Events {
    pub async fn publish(
        &self,
        ctx: CallContext,
        event: Event,
    ) -> Result<CallResult<()>> {
        (self.0)(ctx, event).await
    }
}

pub struct TurnSource(pub Handler<(Cursor, Control), NextTurn>);
#[component_interface(
    namespace = "agent.kernel",
    name = "turn_source",
    version = 1,
    portable
)]
impl TurnSource {
    pub async fn next(
        &self,
        ctx: CallContext,
        cursor: Cursor,
        control: Control,
    ) -> Result<CallResult<NextTurn>> {
        (self.0)(ctx, (cursor, control)).await
    }
}

pub struct Facts {
    pub record: Handler<Fact, Sequence>,
    pub confirm: Handler<Sequence, Receipt>,
}
#[component_interface(
    namespace = "agent.kernel",
    name = "facts",
    version = 1,
    portable
)]
impl Facts {
    pub async fn record(
        &self,
        ctx: CallContext,
        fact: Fact,
    ) -> Result<CallResult<Sequence>> {
        (self.record)(ctx, fact).await
    }
    pub async fn confirm(
        &self,
        ctx: CallContext,
        sequence: Sequence,
    ) -> Result<CallResult<Receipt>> {
        (self.confirm)(ctx, sequence).await
    }
}

pub type Generate = (Request, ServiceRef<Observer>, Control);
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

pub type Execute = (ServiceRef<Events>, Control);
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

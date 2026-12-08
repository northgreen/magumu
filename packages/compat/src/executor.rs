//! 将可发送的内核调用接到LocalSet中的!Send实现
//!
//! 真实处理器、解释器对象与逆操作只留在当前线程，外部持有不透明Endpoint。
//! ACTIVE_CONTEXT传播调用者的资源归属；它不是代码提供者的能力目录，不能据此扩大授权
use crate::{
    Error, GuestContext, Result, Value,
    executor_chain::{Activity, CallChain, Source},
};
use composition_core::{Context, Undo};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fmt,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread::{self, ThreadId},
};
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument;

/// 只在所属LocalSet执行的拥有型future，不要求Send
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;
/// 一次性本地逆操作，接收内核签发的清理上下文
pub type LocalUndo = Box<dyn FnOnce(GuestContext) -> LocalFuture<Result<()>>>;
type Handler = Rc<dyn Fn(GuestContext, Value) -> LocalFuture<Result<Effect>>>;
struct DispatchScope {
    context: GuestContext,
    lineage: Option<CallChain>,
}
tokio::task_local! {static ACTIVE_CONTEXT:GuestContext;}
/// 当前受管调用者；用于派生资源作用域，代码提供者身份由调用上下文另行校验
pub fn active_context() -> Option<GuestContext> {
    ACTIVE_CONTEXT.try_with(Clone::clone).ok()
}
/// 在future执行期间传播真实调用者，仅影响作用域派生而不扩大目录权限
pub async fn in_context<F: Future>(
    context: GuestContext,
    future: F,
) -> F::Output {
    ACTIVE_CONTEXT.scope(context, future).await
}

/// 本地调用结果及清理责任；逆操作可捕获Rc、Lua函数等!Send资源
///
/// value允许失败而undo仍存在，例如资源获取成功后输出转换失败。
/// 调用者必须让内核接管整个Effect，不能仅取value而丢弃回执
pub struct Effect {
    /// 结果或转换错误；即使失败也必须保留undo
    pub value: Result<Value>,
    /// 已成功获取资源的释放责任，None表示无副作用
    pub undo: Option<LocalUndo>,
}
impl Effect {
    /// 没有释放责任的只读结果
    pub fn read(value: Value) -> Self {
        Self {
            value: Ok(value),
            undo: None,
        }
    }
    /// 绑定成功结果与本地释放回执，由受管调用统一接管
    pub fn new(value: Value, undo: LocalUndo) -> Self {
        Self {
            value: Ok(value),
            undo: Some(undo),
        }
    }
    /// 结果转换失败仍携带已有回执，确保内核先登记再交付错误
    pub fn failed(error: Error, undo: Option<LocalUndo>) -> Self {
        Self {
            value: Err(error),
            undo,
        }
    }
}
struct Lease {
    id: u64,
    identity: u64,
    tx: mpsc::UnboundedSender<Command>,
    admission: Option<crate::admission::Admission>,
    ingress: crate::executor_ingress::Ingress,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Release(self.id));
    }
}
/// 可发送的端点身份；真实闭包不离开所属线程，Drop仅排队释放本地登记
#[derive(Clone)]
pub struct Endpoint(Arc<Lease>, Arc<Vec<crate::CapabilityGrant>>);
impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Endpoint").field(&self.0.identity).finish()
    }
}
impl Endpoint {
    /// 在进入core字符串错误边界前复核能力，保留撤权的类型化错误
    pub(crate) fn check_grants(&self) -> Result<()> {
        for grant in self.1.iter() {
            grant.check()?;
        }
        Ok(())
    }
    pub(crate) fn with_grants(
        mut self,
        grants: Vec<crate::CapabilityGrant>,
    ) -> Self {
        Arc::make_mut(&mut self.1).extend(grants);
        self
    }
    /// 端点的进程内诊断身份，不是可兑换权限的令牌
    pub fn identity(&self) -> u64 {
        self.0.identity
    }
    pub(crate) async fn reserve(
        &self,
        context: &GuestContext,
        value: &Value,
    ) -> Result<crate::executor_ingress::Reservation> {
        self.reserve_from(context, value, Source::capture(context.is_cleanup()))
            .await
    }
    pub(crate) async fn reserve_from(
        &self,
        context: &GuestContext,
        value: &Value,
        source: Source,
    ) -> Result<crate::executor_ingress::Reservation> {
        if !context.is_cleanup() {
            self.check_grants()?;
        }
        let permit = self
            .0
            .ingress
            .reserve(
                if context.is_cleanup() {
                    None
                } else {
                    self.0.admission.as_ref()
                },
                if context.is_cleanup() {
                    0
                } else {
                    crate::admission::value_bytes(value, 0)?
                },
                source,
            )
            .await?;
        if !context.is_cleanup() {
            self.check_grants()?;
        }
        Ok(permit)
    }
    pub(crate) async fn call_reserved(
        &self,
        context: GuestContext,
        value: Value,
        permit: crate::executor_ingress::Reservation,
    ) -> Result<composition_core::Effect<Result<Value>>> {
        let (reply, rx) = oneshot::channel();
        self.0
            .tx
            .send(Command::Call {
                span: tracing::Span::current(),
                id: self.0.id,
                permit,
                grants: self.1.clone(),
                context,
                value,
                reply,
            })
            .map_err(|_| Error::Closed)?;
        let mut effect = rx.await.map_err(|_| Error::Closed)??;
        effect.value = effect.value.map(|value| value.with_grants(&self.1));
        Ok(effect)
    }
}
type Reply<T> = oneshot::Sender<Result<T>>;
enum Command {
    Run {
        permit: crate::executor_ingress::Reservation,
        span: tracing::Span,
        context: GuestContext,
        factory: Box<
            dyn FnOnce(LocalExecutor) -> LocalFuture<Result<Effect>> + Send,
        >,
        reply: Reply<composition_core::Effect<Result<Value>>>,
    },
    Call {
        grants: Arc<Vec<crate::CapabilityGrant>>,
        permit: crate::executor_ingress::Reservation,
        span: tracing::Span,
        id: u64,
        context: GuestContext,
        value: Value,
        reply: Reply<composition_core::Effect<Result<Value>>>,
    },
    Undo(u64, GuestContext, Reply<()>),
    Release(u64),
    Close(Reply<()>),
    Check(Reply<()>),
}
struct State {
    next: Cell<u64>,
    handlers: RefCell<BTreeMap<u64, Handler>>,
    undos: RefCell<BTreeMap<u64, LocalUndo>>,
    active: Arc<AtomicUsize>,
    faults: Cell<usize>,
    closed: Cell<bool>,
    owner: ThreadId,
    admission: Option<crate::admission::Admission>,
    ingress: crate::executor_ingress::Ingress,
}
impl State {
    fn check_idle(&self) -> Result<()> {
        let remaining = self.local_remaining() + self.ingress.pending();
        if remaining == 0 {
            Ok(())
        } else {
            Err(Error::ResidualEffects(remaining))
        }
    }
    fn local_remaining(&self) -> usize {
        self.undos.borrow().len()
            + self.active.load(Ordering::Acquire)
            + self.faults.get()
    }
    fn id(&self) -> u64 {
        let id = self.next.get();
        self.next
            .set(id.checked_add(1).expect("local identity exhausted"));
        id
    }
}
/// LocalSet内的Rc执行器；先关闭组合Runtime，再close以确认没有残余回执
#[derive(Clone)]
pub struct LocalExecutor {
    state: Rc<State>,
    tx: mpsc::UnboundedSender<Command>,
}
/// Send代理只搬运工厂，非Send future在所属LocalSet中创建并执行
#[derive(Clone)]
pub struct LocalDispatcher {
    tx: mpsc::UnboundedSender<Command>,
    admission: Option<crate::admission::Admission>,
    ingress: crate::executor_ingress::Ingress,
}
impl LocalDispatcher {
    pub(crate) async fn check_idle(&self) -> Result<()> {
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(Command::Check(reply))
            .map_err(|_| Error::Closed)?;
        receive.await.map_err(|_| Error::Closed)?
    }
    /// 把Send工厂交给所属LocalSet创建future，返回可由core接管的回执
    ///
    /// 此底层接口应在受管操作内使用；Closed或panic分别保留明确错误
    pub async fn execute(
        &self,
        context: GuestContext,
        factory: impl FnOnce(LocalExecutor) -> LocalFuture<Result<Effect>>
        + Send
        + 'static,
    ) -> Result<composition_core::Effect<Result<Value>>> {
        let bytes = std::mem::size_of_val(&factory);
        self.execute_sized(context, bytes, factory).await
    }
    /// 显式申报工厂及堆上捕获负载总字节；预算在受理前检查。
    ///
    /// 闭包无法反射堆分配，调用方须包含捕获的String、Vec等拥有型数据。
    pub async fn execute_sized(
        &self,
        context: GuestContext,
        payload_bytes: usize,
        factory: impl FnOnce(LocalExecutor) -> LocalFuture<Result<Effect>>
        + Send
        + 'static,
    ) -> Result<composition_core::Effect<Result<Value>>> {
        let permit = self.reserve(&context, payload_bytes).await?;
        self.execute_reserved(context, permit, factory).await
    }
    pub(crate) async fn reserve(
        &self,
        context: &GuestContext,
        payload_bytes: usize,
    ) -> Result<crate::executor_ingress::Reservation> {
        self.ingress
            .reserve(
                if context.is_cleanup() {
                    None
                } else {
                    self.admission.as_ref()
                },
                payload_bytes,
                Source::capture(context.is_cleanup()),
            )
            .await
    }
    pub(crate) async fn execute_reserved(
        &self,
        context: GuestContext,
        permit: crate::executor_ingress::Reservation,
        factory: impl FnOnce(LocalExecutor) -> LocalFuture<Result<Effect>>
        + Send
        + 'static,
    ) -> Result<composition_core::Effect<Result<Value>>> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Command::Run {
                permit,
                span: tracing::Span::current(),
                context,
                factory: Box::new(factory),
                reply,
            })
            .map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }
}
impl LocalExecutor {
    /// 获取仅发送工厂的代理；真实执行器与future仍留在原线程
    pub fn dispatcher(&self) -> LocalDispatcher {
        LocalDispatcher {
            tx: self.tx.clone(),
            admission: self.state.admission.clone(),
            ingress: self.state.ingress.clone(),
        }
    }
    /// 在当前LocalSet启动分发循环；缺少LocalSet会panic
    pub fn new() -> Self {
        Self::with_admission(None)
    }
    pub(crate) fn with_admission(
        admission: Option<crate::admission::Admission>,
    ) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let state = Rc::new(State {
            next: Cell::new(1),
            handlers: RefCell::new(BTreeMap::new()),
            undos: RefCell::new(BTreeMap::new()),
            active: Arc::new(AtomicUsize::new(0)),
            faults: Cell::new(0),
            closed: Cell::new(false),
            owner: thread::current().id(),
            admission,
            ingress: crate::executor_ingress::Ingress::default(),
        });
        let executor = Self {
            state: state.clone(),
            tx: tx.clone(),
        };
        tokio::task::spawn_local(async move {
            while let Some(command) = rx.recv().await {
                match command {
                    Command::Run {
                        permit,
                        span,
                        context,
                        factory,
                        reply,
                    } => {
                        let lineage = permit.lineage();
                        drop(permit);
                        let _entered = span.enter();
                        let local = LocalExecutor {
                            state: state.clone(),
                            tx: tx.clone(),
                        };
                        dispatch_future(
                            state.clone(),
                            tx.clone(),
                            DispatchScope { context, lineage },
                            Box::pin(async move { factory(local).await }),
                            reply,
                        );
                    }
                    Command::Call {
                        grants,
                        permit,
                        span,
                        id,
                        context,
                        value,
                        reply,
                    } => {
                        let lineage = permit.lineage();
                        drop(permit);
                        let _entered = span.enter();
                        dispatch(
                            state.clone(),
                            tx.clone(),
                            id,
                            grants,
                            DispatchScope { context, lineage },
                            value,
                            reply,
                        )
                    }
                    Command::Undo(id, context, reply) => {
                        undo(state.clone(), id, context, reply)
                    }
                    Command::Release(id) => {
                        state.handlers.borrow_mut().remove(&id);
                    }
                    Command::Close(reply) => {
                        state.ingress.stop_roots();
                        if let Err(error) =
                            state.ingress.finish(state.local_remaining())
                        {
                            let _ = reply.send(Err(error));
                            continue;
                        }
                        state.closed.set(true);
                        if let Some(admission) = &state.admission {
                            admission.close();
                        }
                        state.handlers.borrow_mut().clear();
                        let _ = reply.send(Ok(()));
                        break;
                    }
                    Command::Check(reply) => {
                        let _ = reply.send(state.check_idle());
                    }
                }
            }
        });
        executor
    }
    /// 创建执行器时的线程身份，供检查语言资源归属
    pub fn owner_thread(&self) -> ThreadId {
        self.state.owner
    }
    /// 登记可克隆调用的本地处理器；关闭后返回Closed
    pub fn endpoint<F>(&self, handler: F) -> Result<Endpoint>
    where
        F: Fn(GuestContext, Value) -> LocalFuture<Result<Effect>> + 'static,
    {
        if self.state.closed.get() {
            return Err(Error::Closed);
        }
        let id = self.state.id();
        self.state
            .handlers
            .borrow_mut()
            .insert(id, Rc::new(handler));
        Ok(Endpoint(
            Arc::new(Lease {
                id,
                identity: {
                    static NEXT: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    NEXT.fetch_update(
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                        |n| n.checked_add(1),
                    )
                    .expect("endpoint identity exhausted")
                },
                tx: self.tx.clone(),
                admission: self.state.admission.clone(),
                ingress: self.state.ingress.clone(),
            }),
            Arc::new(Vec::new()),
        ))
    }
    /// 当前已登记处理器数；最后句柄Drop的释放命令可能尚在队列中
    pub fn live_endpoints(&self) -> usize {
        self.state.handlers.borrow().len()
    }
    /// 停止新根受理；已有票据、在途工作或逆操作返回ResidualEffects。
    ///
    /// 失败后保留分派及清理循环，已有操作继续执行；排空后再次close确认。
    pub async fn close(&self) -> Result<()> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Command::Close(reply))
            .map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }
}
impl Default for LocalExecutor {
    fn default() -> Self {
        Self::new()
    }
}

fn dispatch(
    state: Rc<State>,
    tx: mpsc::UnboundedSender<Command>,
    id: u64,
    grants: Arc<Vec<crate::CapabilityGrant>>,
    scope: DispatchScope,
    value: Value,
    reply: Reply<composition_core::Effect<Result<Value>>>,
) {
    // 只在同步查表时借用RefCell；用户future与逆操作执行不能跨await持借用
    let Some(handler) = state.handlers.borrow().get(&id).cloned() else {
        let _ = reply.send(Err(Error::Closed));
        return;
    };
    let future = Box::pin({
        let context = scope.context.clone();
        async move {
            if !context.is_cleanup() {
                for grant in grants.iter() {
                    if let Err(error) = grant.check() {
                        return Ok(Effect::failed(error, None));
                    }
                }
            }
            handler(context, value).await
        }
    });
    dispatch_future(state, tx, scope, future, reply);
}
fn dispatch_future(
    state: Rc<State>,
    tx: mpsc::UnboundedSender<Command>,
    scope: DispatchScope,
    future: LocalFuture<Result<Effect>>,
    reply: Reply<composition_core::Effect<Result<Value>>>,
) {
    let DispatchScope { context, lineage } = scope;
    let activity = Activity::start(state.active.clone());
    let cleanup = context.clone();
    let check_context = context.clone();
    let future = async move {
        let _lease = if check_context.is_cleanup() {
            None
        } else {
            match check_context.pin_installed().await {
                Ok(lease) => Some(lease),
                Err(error) => return Ok(Effect::failed(error, None)),
            }
        };
        if let Err(error) = check_context.check_grants() {
            return Ok(Effect::failed(error, None));
        }
        future.await
    };
    let task = tokio::task::spawn_local(CallChain::scope(
        lineage,
        activity.clone(),
        ACTIVE_CONTEXT
            .scope(context.clone(), future)
            .in_current_span(),
    ));
    tokio::task::spawn_local(async move {
        let result = task
            .await
            .map_err(|e| Error::Panicked(e.to_string()))
            .and_then(|r| r);
        if matches!(result, Err(Error::Panicked(_))) {
            state.faults.set(state.faults.get() + 1);
        }
        let has_undo =
            result.as_ref().is_ok_and(|effect| effect.undo.is_some());
        let result = result.map(|effect| {
            let undo = if let Some(inverse) = effect.undo {
                let id = state.id();
                state.undos.borrow_mut().insert(id, inverse);
                Undo::new(move |context: Context| async move {
                    let (reply, rx) = oneshot::channel();
                    let context = cleanup.cleanup(context);
                    tx.send(Command::Undo(id, context, reply)).map_err(
                        |_| {
                            composition_core::Error::CleanupFailed(
                                "local executor closed".into(),
                            )
                        },
                    )?;
                    rx.await
                        .map_err(|_| {
                            composition_core::Error::CleanupFailed(
                                "local undo response lost".into(),
                            )
                        })?
                        .map_err(|e| {
                            composition_core::Error::CleanupFailed(
                                e.to_string(),
                            )
                        })
                })
            } else {
                Undo::noop()
            };
            composition_core::Effect::new(effect.value, undo)
        });
        // 常规受管调用由core持有接收方；底层调用者丢弃回复时再交core接管。
        // 原owner已失效则保留本地undo及故障，close明确返回残余。
        if let Err(Ok(effect)) = reply.send(result) {
            drop(effect.value);
            if has_undo && context.retain_undo(effect.undo).await.is_err() {
                state.faults.set(state.faults.get() + 1);
            }
        }
        drop(activity);
    });
}
#[cfg(test)]
#[path = "executor_close_tests.rs"]
mod close_tests;
#[cfg(test)]
#[path = "executor_cooperative_tests.rs"]
mod cooperative_tests;
fn undo(state: Rc<State>, id: u64, context: GuestContext, reply: Reply<()>) {
    let Some(inverse) = state.undos.borrow_mut().remove(&id) else {
        let _ = reply.send(Err(Error::Closed));
        return;
    };
    let activity = Activity::start(state.active.clone());
    let task = tokio::task::spawn_local(async move { inverse(context).await });
    tokio::task::spawn_local(async move {
        let result = task
            .await
            .map_err(|e| Error::Panicked(e.to_string()))
            .and_then(|r| r);
        if result.is_err() {
            state.faults.set(state.faults.get() + 1);
        }
        drop(activity);
        let _ = reply.send(result);
    });
}

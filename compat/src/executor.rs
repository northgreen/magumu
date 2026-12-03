//! 将可发送的内核调用接到LocalSet中的!Send实现
//!
//! 真实处理器、解释器对象与逆操作只留在当前线程，外部持有不透明Endpoint。
//! ACTIVE_CONTEXT传播调用者的资源归属；它不是代码提供者的能力目录，不能据此扩大授权
use crate::{Error, GuestContext, Result, Value};
use composition_core::{Context, Undo};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fmt,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    thread::{self, ThreadId},
};
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument;

/// 只在所属LocalSet执行的拥有型future，不要求Send
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;
/// 一次性本地逆操作，接收内核签发的清理上下文
pub type LocalUndo = Box<dyn FnOnce(GuestContext) -> LocalFuture<Result<()>>>;
type Handler = Rc<dyn Fn(GuestContext, Value) -> LocalFuture<Result<Effect>>>;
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
    pub(crate) async fn call(
        &self,
        context: GuestContext,
        value: Value,
    ) -> Result<composition_core::Effect<Result<Value>>> {
        if !context.is_cleanup() {
            self.check_grants()?;
        }
        let (reply, rx) = oneshot::channel();
        self.0
            .tx
            .send(Command::Call {
                span: tracing::Span::current(),
                id: self.0.id,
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
        span: tracing::Span,
        context: GuestContext,
        factory: Box<
            dyn FnOnce(LocalExecutor) -> LocalFuture<Result<Effect>> + Send,
        >,
        reply: Reply<composition_core::Effect<Result<Value>>>,
    },
    Call {
        span: tracing::Span,
        id: u64,
        context: GuestContext,
        value: Value,
        reply: Reply<composition_core::Effect<Result<Value>>>,
    },
    Undo(u64, GuestContext, Reply<()>),
    Release(u64),
    Close(Reply<()>),
}
struct State {
    next: Cell<u64>,
    handlers: RefCell<BTreeMap<u64, Handler>>,
    undos: RefCell<BTreeMap<u64, LocalUndo>>,
    active: Cell<usize>,
    faults: Cell<usize>,
    closed: Cell<bool>,
    owner: ThreadId,
}
impl State {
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
}
impl LocalDispatcher {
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
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Command::Run {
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
        }
    }
    /// 在当前LocalSet启动分发循环；缺少LocalSet会panic
    pub fn new() -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let state = Rc::new(State {
            next: Cell::new(1),
            handlers: RefCell::new(BTreeMap::new()),
            undos: RefCell::new(BTreeMap::new()),
            active: Cell::new(0),
            faults: Cell::new(0),
            closed: Cell::new(false),
            owner: thread::current().id(),
        });
        let executor = Self {
            state: state.clone(),
            tx: tx.clone(),
        };
        tokio::task::spawn_local(async move {
            while let Some(command) = rx.recv().await {
                match command {
                    Command::Run {
                        span,
                        context,
                        factory,
                        reply,
                    } => {
                        let _entered = span.enter();
                        let local = LocalExecutor {
                            state: state.clone(),
                            tx: tx.clone(),
                        };
                        dispatch_future(
                            state.clone(),
                            tx.clone(),
                            context,
                            Box::pin(async move { factory(local).await }),
                            reply,
                        );
                    }
                    Command::Call {
                        span,
                        id,
                        context,
                        value,
                        reply,
                    } => {
                        let _entered = span.enter();
                        dispatch(
                            state.clone(),
                            tx.clone(),
                            id,
                            context,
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
                        let remaining = state.undos.borrow().len()
                            + state.active.get()
                            + state.faults.get();
                        if remaining != 0 {
                            let _ = reply
                                .send(Err(Error::ResidualEffects(remaining)));
                            continue;
                        }
                        state.closed.set(true);
                        state.handlers.borrow_mut().clear();
                        let _ = reply.send(Ok(()));
                        break;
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
            }),
            Arc::new(Vec::new()),
        ))
    }
    /// 当前已登记处理器数；最后句柄Drop的释放命令可能尚在队列中
    pub fn live_endpoints(&self) -> usize {
        self.state.handlers.borrow().len()
    }
    /// 无在途工作、待执行或失败逆操作时才关闭，否则返回ResidualEffects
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
    context: GuestContext,
    value: Value,
    reply: Reply<composition_core::Effect<Result<Value>>>,
) {
    // 只在同步查表时借用RefCell；用户future与逆操作执行不能跨await持借用
    let Some(handler) = state.handlers.borrow().get(&id).cloned() else {
        let _ = reply.send(Err(Error::Closed));
        return;
    };
    let future = Box::pin({
        let context = context.clone();
        async move { handler(context, value).await }
    });
    dispatch_future(state, tx, context, future, reply);
}
fn dispatch_future(
    state: Rc<State>,
    tx: mpsc::UnboundedSender<Command>,
    context: GuestContext,
    future: LocalFuture<Result<Effect>>,
    reply: Reply<composition_core::Effect<Result<Value>>>,
) {
    state.active.set(state.active.get() + 1);
    let cleanup = context.clone();
    let task = tokio::task::spawn_local(
        ACTIVE_CONTEXT
            .scope(context.clone(), future)
            .in_current_span(),
    );
    tokio::task::spawn_local(async move {
        let result = task
            .await
            .map_err(|e| Error::Panicked(e.to_string()))
            .and_then(|r| r);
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
        state.active.set(state.active.get() - 1);
        // 端点只从core持有的惯性操作进入，guest取消等待不能取消此接收方
        let _ = reply.send(result);
    });
}
fn undo(state: Rc<State>, id: u64, context: GuestContext, reply: Reply<()>) {
    let Some(inverse) = state.undos.borrow_mut().remove(&id) else {
        let _ = reply.send(Err(Error::Closed));
        return;
    };
    state.active.set(state.active.get() + 1);
    let task = tokio::task::spawn_local(async move { inverse(context).await });
    tokio::task::spawn_local(async move {
        let result = task
            .await
            .map_err(|e| Error::Panicked(e.to_string()))
            .and_then(|r| r);
        if result.is_err() {
            state.faults.set(state.faults.get() + 1);
        }
        state.active.set(state.active.get() - 1);
        let _ = reply.send(result);
    });
}

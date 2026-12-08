//! 模块端执行器：每次 step 只轮询一次 future，不阻塞宿主；回调通过消息挂起
mod entry;
mod reactor;
mod targets;
pub use entry::step;
#[doc(hidden)]
pub use reactor::IoModule;
#[cfg(test)]
#[path = "sdk_tests.rs"]
mod tests;
use crate::{
    Wire,
    wire::{Request, Response},
};
use composition_compat::Contract;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};
use targets::Targets;
pub(crate) use targets::{Exports, LocalTarget};

/// 将可移植错误写入既有ABI字符串槽，宿主恢复其分类及有界细节。
/// 低层原生与内核错误沿用文本边界；编码预算由共享信封实现约束。
pub fn encode_error(error: composition_compat::Error) -> String {
    crate::shared::error::encode(error)
}

/// 模块所属线程上轮询的 future；Pending 后由宿主继续驱动，不要求 Send
pub type NativeFuture<T> =
    Pin<Box<dyn Future<Output = std::result::Result<T, String>>>>;
/// 消费一次的逆操作；使用宿主提供的清理调用通道，不能返回新的逆操作
pub type Inverse = Box<dyn FnOnce(Host) -> NativeFuture<Wire>>;
/// 模块调用结果与独立清理责任；value 失败不影响 undo 回执登记
pub struct NativeEffect {
    /// 业务输出或模块错误，最终经 Complete 消息返回
    pub value: std::result::Result<Wire, String>,
    /// 若已产生副作用，完成轮询时登记的一次性逆操作
    pub undo: Option<Inverse>,
}
impl NativeEffect {
    /// 构造没有逆操作的成功结果
    pub fn read(value: Wire) -> Self {
        Self {
            value: Ok(value),
            undo: None,
        }
    }
}
type Handler =
    Rc<dyn Fn(Host, String, Vec<Wire>) -> NativeFuture<NativeEffect>>;
#[derive(Default)]
struct Channel {
    pending: Option<(u64, String, Vec<Wire>)>,
    reply: Option<std::result::Result<Wire, String>>,
    waiter: Option<Waker>,
    busy: bool,
    exports: Exports,
}
/// 单个请求的宿主调用通道与实例对象表，不可跨实例作为授权凭据复用
///
/// 同一通道只允许一个未完成的宿主请求；克隆共享该限制。取消等待不会自动
/// 释放已委托的能力，VM/模块的清理路径须负责 release 或实例级销毁
#[derive(Clone)]
pub struct Host(
    Rc<RefCell<Channel>>,
    Rc<RefCell<BTreeMap<u64, Handler>>>,
    u64,
    Rc<RefCell<Targets>>,
);
impl Host {
    pub(crate) fn domain(&self) -> u64 {
        self.2
    }
    /// 撤销本模块派生对象的表项；根 target=0 不受影响，不执行对象逆操作
    pub fn forget_guest(&self, target: u64) {
        if target != 0 {
            let mut targets = self.3.borrow_mut();
            targets.exported.remove(&target);
            targets.local.remove(&target);
            drop(targets);
            let removed = self.1.borrow_mut().remove(&target);
            drop(removed);
        }
    }
    /// 将处理器发布为单参数 `$call` 能力；契约或对象 ID 分配错误直接返回
    pub fn callback(
        &self,
        handler: impl Fn(Host, Wire) -> NativeFuture<NativeEffect> + 'static,
    ) -> std::result::Result<Wire, String> {
        let descriptor = Contract {
            interface: composition_compat::InterfaceId {
                namespace: "composition".into(),
                name: "callback".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "$call".into(),
                composition_compat::Method {
                    arguments: vec![composition_compat::Shape::Dynamic],
                    output: composition_compat::Shape::Dynamic,
                },
            )]),
        };
        let value =
            self.object(descriptor, move |host, method, mut args| {
                if method != "$call" || args.len() != 1 {
                    return Box::pin(async {
                        Err("回调参数无效".into())
                    });
                }
                handler(host, args.remove(0))
            })?;
        let Wire::Guest(mut capability) = value else {
            unreachable!()
        };
        capability.contract = None;
        Ok(Wire::Guest(capability))
    }
    /// 通过宿主异步计时，不阻塞 step；超过宿主允许的 24 小时范围返回错误
    pub async fn sleep(
        &self,
        milliseconds: u64,
    ) -> std::result::Result<(), String> {
        self.call(0, "$sleep", vec![Wire::Unsigned(milliseconds)])
            .await
            .map(|_| ())
    }
    /// 请求删除宿主能力表中的 target；不会代替模块派生对象的 Release 消息
    pub async fn release(
        &self,
        target: u64,
    ) -> std::result::Result<(), String> {
        self.call(target, "$release", vec![]).await.map(|_| ())
    }
    /// 校验契约并登记派生对象，返回 Guest 能力；无效契约或 ID 耗尽返回错误
    ///
    /// handler 捕获保留到对象表移除或模块销毁，执行期间不持有对象表借用
    pub fn object(
        &self,
        contract: Contract,
        handler: impl Fn(Host, String, Vec<Wire>) -> NativeFuture<NativeEffect>
        + 'static,
    ) -> std::result::Result<Wire, String> {
        contract.validate().map_err(|e| e.to_string())?;
        let mut objects = self.1.borrow_mut();
        static NEXT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let id = NEXT
            .fetch_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |v| v.checked_add(1),
            )
            .map_err(|_| "native object exhausted")?;
        objects.insert(id, Rc::new(handler));
        self.3.borrow_mut().exported.insert(id);
        Ok(Wire::Guest(crate::Capability {
            id,
            contract: Some(contract),
        }))
    }
    /// 发出宿主能力调用并等待 Resume；同一通道重叠调用返回错误
    ///
    /// target 只能使用该实例已获委托的 ID（0 的保留操作除外）。通道借用在
    /// await 前释放，允许宿主在后续 step 恢复；远端错误以文本原样传播
    /// 等待 future 被丢弃不会复位通道，不能取消后拿同一 Host 克隆另发请求
    pub async fn call(
        &self,
        target: u64,
        method: impl Into<String>,
        arguments: Vec<Wire>,
    ) -> std::result::Result<Wire, String> {
        self.call_exported(target, method.into(), arguments, Exports::default())
            .await
    }
    /// 能力批次随本条待发送调用交接；busy 拒绝不提交任何导出
    pub(crate) async fn call_exported(
        &self,
        target: u64,
        method: String,
        arguments: Vec<Wire>,
        mut exports: Exports,
    ) -> std::result::Result<Wire, String> {
        {
            let mut channel = self.0.borrow_mut();
            if channel.busy {
                return Err(
                    "一个调用作用域中不能重叠发起未等待的宿主调用".into()
                );
            }
            channel.busy = true;
            channel.pending = Some((target, method, arguments));
            channel.exports.append(&mut exports);
        }
        std::future::poll_fn(|context| {
            let mut channel = self.0.borrow_mut();
            match channel.reply.take() {
                Some(value) => {
                    channel.busy = false;
                    channel.waiter = None;
                    Poll::Ready(value)
                }
                None => {
                    // pump 可由模块 LocalSet 子任务等待，Resume 必须唤醒真实任务。
                    channel.waiter = Some(context.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}
struct Call {
    future: NativeFuture<NativeEffect>,
    host: Host,
}
/// 实例只在所属线程访问；对象与回执均有不重复的实例内身份
pub struct Module {
    domain: u64,
    contract: Contract,
    objects: Rc<RefCell<BTreeMap<u64, Handler>>>,
    targets: Rc<RefCell<Targets>>,
    calls: BTreeMap<u64, Call>,
    undos: BTreeMap<u64, Inverse>,
    next: u64,
    exports: Exports,
}
impl Drop for Module {
    fn drop(&mut self) {
        // handler 可能捕获 Host 并反向持有 objects；按调用、回执、对象顺序
        // 显式清空可断开实例本地 Rc 环，不用于跳过宿主仍持有的失败逆操作
        self.calls.clear();
        self.undos.clear();
        self.objects.borrow_mut().clear();
    }
}
impl Module {
    /// 装配根对象和独立请求/回执表，不调用 handler，也不产生外部副作用
    ///
    /// handler 的 future 每次 step 只轮询一次；不得同步阻塞或在借用实例时重入
    pub fn new(
        contract: Contract,
        handler: impl Fn(Host, String, Vec<Wire>) -> NativeFuture<NativeEffect>
        + 'static,
    ) -> Self {
        Self {
            domain: {
                static NEXT: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            contract,
            targets: Rc::default(),
            objects: Rc::new(RefCell::new(BTreeMap::from([(
                0,
                Rc::new(handler) as Handler,
            )]))),
            calls: BTreeMap::new(),
            undos: BTreeMap::new(),
            next: 1,
            exports: Exports::default(),
        }
    }
    fn poll(&mut self, request: u64) -> Response {
        let Some(mut call) = self.calls.remove(&request) else {
            return failure("未知请求");
        };
        let mut context = Context::from_waker(Waker::noop());
        match call.future.as_mut().poll(&mut context) {
            Poll::Ready(Ok(effect)) => {
                self.exports.append(&mut call.host.0.borrow_mut().exports);
                // 回执必须先登记，再发送结果；错误结果也可能已经产生副作用
                let receipt = effect.undo.map(|undo| {
                    let id = self.next;
                    self.next += 1;
                    self.undos.insert(id, undo);
                    id
                });
                Response::Complete {
                    result: effect.value,
                    receipt,
                }
            }
            Poll::Ready(Err(error)) => Response::Complete {
                result: Err(error),
                receipt: None,
            },
            Poll::Pending => {
                let mut channel = call.host.0.borrow_mut();
                let pending = channel.pending.take();
                if pending.is_some() {
                    self.exports.append(&mut channel.exports);
                }
                drop(channel);
                self.calls.insert(request, call);
                match pending {
                    Some((target, method, arguments)) => Response::HostCall {
                        target,
                        method,
                        arguments,
                    },
                    None => Response::Pending {},
                }
            }
        }
    }
    fn step(&mut self, request: Request) -> Response {
        self.collect_targets();
        match request {
            Request::Describe {} => Response::Description {
                contract: self.contract.clone(),
            },
            Request::Start {
                request,
                target,
                method,
                arguments,
            } => {
                if self.calls.contains_key(&request) {
                    return failure("重复请求ID");
                }
                let Some(handler) = self.objects.borrow().get(&target).cloned()
                else {
                    return failure("未知对象");
                };
                let host = Host(
                    Rc::default(),
                    self.objects.clone(),
                    self.domain,
                    self.targets.clone(),
                );
                let future = handler(host.clone(), method, arguments);
                self.calls.insert(request, Call { host, future });
                self.poll(request)
            }
            Request::Poll { request } => self.poll(request),
            Request::Resume { request, result } => {
                let Some(call) = self.calls.get_mut(&request) else {
                    return failure("未知恢复请求");
                };
                let mut channel = call.host.0.borrow_mut();
                if !channel.busy
                    || channel.pending.is_some()
                    || channel.reply.is_some()
                {
                    return failure("请求没有等待宿主回复");
                }
                channel.reply = Some(result);
                let waiter = channel.waiter.take();
                drop(channel);
                if let Some(waiter) = waiter {
                    waiter.wake();
                }
                self.poll(request)
            }
            Request::Undo { request, receipt } => {
                if self.calls.contains_key(&request) {
                    return failure("重复请求ID");
                }
                let Some(undo) = self.undos.remove(&receipt) else {
                    return failure("未知或已消费回执");
                };
                let host = Host(
                    Rc::default(),
                    self.objects.clone(),
                    self.domain,
                    self.targets.clone(),
                );
                let future = undo(host.clone());
                self.calls.insert(
                    request,
                    Call {
                        host,
                        future: Box::pin(async move {
                            Ok(NativeEffect::read(future.await?))
                        }),
                    },
                );
                self.poll(request)
            }
            Request::Release { target } => {
                if target != 0 {
                    self.targets.borrow_mut().exported.remove(&target);
                    self.release_target(target);
                }
                Response::Released {}
            }
        }
    }
    /// 只有完整响应编码成功才提交本批 Export；失败仍保留已登记 undo
    fn encode_response(
        &mut self,
        response: &Response,
    ) -> std::result::Result<Vec<u8>, crate::codec::CodecError> {
        let exports = std::mem::take(&mut self.exports);
        let bytes = crate::codec::encode(response)?;
        exports.commit();
        Ok(bytes)
    }
}
fn failure(message: &str) -> Response {
    Response::Complete {
        result: Err(message.into()),
        receipt: None,
    }
}

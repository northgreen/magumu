//! 模块端执行器：每次 step 只轮询一次 future，不阻塞宿主；回调通过消息挂起
#[cfg(test)]
#[path = "sdk_tests.rs"]
mod tests;
use crate::{
    Wire,
    abi::*,
    wire::{Request, Response},
};
use composition_compat::Contract;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::c_void,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

pub type NativeFuture<T> = Pin<Box<dyn Future<Output = std::result::Result<T, String>>>>;
pub type Inverse = Box<dyn FnOnce(Host) -> NativeFuture<Wire>>;
pub struct NativeEffect {
    pub value: std::result::Result<Wire, String>,
    pub undo: Option<Inverse>,
}
impl NativeEffect {
    pub fn read(value: Wire) -> Self {
        Self {
            value: Ok(value),
            undo: None,
        }
    }
}
type Handler = Rc<dyn Fn(Host, String, Vec<Wire>) -> NativeFuture<NativeEffect>>;
#[derive(Default)]
struct Channel {
    pending: Option<(u64, String, Vec<Wire>)>,
    reply: Option<std::result::Result<Wire, String>>,
    busy: bool,
}
#[derive(Clone)]
pub struct Host(Rc<RefCell<Channel>>, Rc<RefCell<BTreeMap<u64, Handler>>>);
impl Host {
    pub fn forget_guest(&self, target: u64) {
        if target != 0 {
            self.1.borrow_mut().remove(&target);
        }
    }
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
        let value = self.object(descriptor, move |host, method, mut args| {
            if method != "$call" || args.len() != 1 {
                return Box::pin(async { Err("回调参数无效".into()) });
            }
            handler(host, args.remove(0))
        })?;
        let Wire::Guest(mut capability) = value else {
            unreachable!()
        };
        capability.contract = None;
        Ok(Wire::Guest(capability))
    }
    pub async fn sleep(&self, milliseconds: u64) -> std::result::Result<(), String> {
        self.call(0, "$sleep", vec![Wire::Unsigned(milliseconds)])
            .await
            .map(|_| ())
    }
    pub async fn release(&self, target: u64) -> std::result::Result<(), String> {
        self.call(target, "$release", vec![]).await.map(|_| ())
    }
    pub fn object(
        &self,
        contract: Contract,
        handler: impl Fn(Host, String, Vec<Wire>) -> NativeFuture<NativeEffect> + 'static,
    ) -> std::result::Result<Wire, String> {
        contract.validate().map_err(|e| e.to_string())?;
        let mut objects = self.1.borrow_mut();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT
            .fetch_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |v| v.checked_add(1),
            )
            .map_err(|_| "native object exhausted")?;
        objects.insert(id, Rc::new(handler));
        Ok(Wire::Guest(crate::Capability {
            id,
            contract: Some(contract),
        }))
    }
    pub async fn call(
        &self,
        target: u64,
        method: impl Into<String>,
        arguments: Vec<Wire>,
    ) -> std::result::Result<Wire, String> {
        {
            let mut channel = self.0.borrow_mut();
            if channel.busy {
                return Err("一个调用作用域中不能重叠发起未等待的宿主调用".into());
            }
            channel.busy = true;
            channel.pending = Some((target, method.into(), arguments));
        }
        std::future::poll_fn(|_| {
            let mut channel = self.0.borrow_mut();
            match channel.reply.take() {
                Some(value) => {
                    channel.busy = false;
                    Poll::Ready(value)
                }
                None => Poll::Pending,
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
    contract: Contract,
    objects: Rc<RefCell<BTreeMap<u64, Handler>>>,
    calls: BTreeMap<u64, Call>,
    undos: BTreeMap<u64, Inverse>,
    next: u64,
}
impl Drop for Module {
    fn drop(&mut self) {
        self.calls.clear();
        self.undos.clear();
        self.objects.borrow_mut().clear();
    }
}
impl Module {
    pub fn new(
        contract: Contract,
        handler: impl Fn(Host, String, Vec<Wire>) -> NativeFuture<NativeEffect> + 'static,
    ) -> Self {
        Self {
            contract,
            objects: Rc::new(RefCell::new(BTreeMap::from([(
                0,
                Rc::new(handler) as Handler,
            )]))),
            calls: BTreeMap::new(),
            undos: BTreeMap::new(),
            next: 1,
        }
    }
    fn poll(&mut self, request: u64) -> Response {
        let Some(mut call) = self.calls.remove(&request) else {
            return failure("未知请求");
        };
        let mut context = Context::from_waker(Waker::noop());
        match call.future.as_mut().poll(&mut context) {
            Poll::Ready(Ok(effect)) => {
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
                let pending = call.host.0.borrow_mut().pending.take();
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
                let Some(handler) = self.objects.borrow().get(&target).cloned() else {
                    return failure("未知对象");
                };
                let host = Host(Rc::default(), self.objects.clone());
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
                if !channel.busy || channel.pending.is_some() || channel.reply.is_some() {
                    return failure("请求没有等待宿主回复");
                }
                channel.reply = Some(result);
                drop(channel);
                self.poll(request)
            }
            Request::Undo { request, receipt } => {
                if self.calls.contains_key(&request) {
                    return failure("重复请求ID");
                }
                let Some(undo) = self.undos.remove(&receipt) else {
                    return failure("未知或已消费回执");
                };
                let host = Host(Rc::default(), self.objects.clone());
                let future = undo(host.clone());
                self.calls.insert(
                    request,
                    Call {
                        host,
                        future: Box::pin(async move { Ok(NativeEffect::read(future.await?)) }),
                    },
                );
                self.poll(request)
            }
            Request::Release { target } => {
                if target != 0 {
                    self.objects.borrow_mut().remove(&target);
                }
                Response::Released {}
            }
        }
    }
}
fn failure(message: &str) -> Response {
    Response::Complete {
        result: Err(message.into()),
        receipt: None,
    }
}
/// # Safety
/// state 必须由本模块的 create 生成；输入和 writer 必须在此调用期间有效
pub unsafe fn step(
    state: *mut c_void,
    input: *const u8,
    length: usize,
    writer: Writer,
    user: *mut c_void,
) -> i32 {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if state.is_null() || input.is_null() || length > crate::codec::MAX_FRAME_BYTES {
            return -1;
        }
        // ABI由可信模块与宿主共同遵守，裸切片只在本次step内借用
        let bytes = unsafe { std::slice::from_raw_parts(input, length) };
        let request = match crate::codec::decode(bytes) {
            Ok(v) => v,
            Err(_) => return -2,
        };
        let response = unsafe { &mut *state.cast::<Module>() }.step(request);
        let bytes = match crate::codec::encode(&response) {
            Ok(v) => v,
            Err(_) => return -3,
        };
        unsafe { writer(user, bytes.as_ptr(), bytes.len()) };
        0
    }));
    outcome.unwrap_or(-4)
}
#[macro_export]
macro_rules! export_module {
    ($factory:path) => {
        unsafe extern "C" fn composition_create() -> *mut ::std::ffi::c_void {
            ::std::panic::catch_unwind(|| Box::into_raw(Box::new($factory())).cast())
                .unwrap_or(::std::ptr::null_mut())
        }
        unsafe extern "C" fn composition_step(
            state: *mut ::std::ffi::c_void,
            input: *const u8,
            length: usize,
            writer: $crate::abi::Writer,
            user: *mut ::std::ffi::c_void,
        ) -> i32 {
            unsafe { $crate::sdk::step(state, input, length, writer, user) }
        }
        unsafe extern "C" fn composition_destroy(state: *mut ::std::ffi::c_void) {
            let _ = ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| {
                if !state.is_null() {
                    unsafe { drop(Box::from_raw(state.cast::<$crate::sdk::Module>())) };
                }
            }));
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn composition_module_v2() -> *const $crate::abi::NativeApi {
            static API: $crate::abi::NativeApi = $crate::abi::NativeApi {
                version: $crate::abi::ABI_VERSION,
                create: composition_create,
                step: composition_step,
                destroy: composition_destroy,
            };
            &API
        }
    };
}

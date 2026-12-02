//! 模块自有的 I/O 执行线程；只有拥有型字节通过线程边界。
//!
//! Tokio TLS 属于实际编译该模块的 Tokio 副本，因此宿主 reactor 的
//! enter guard 无法授予模块 I/O 权。此桥把 Module、Host 和所有 !Send
//! 业务状态从创建到析构固定在模块线程，退出并 join 后才允许卸载代码。
use super::Module;
use crate::abi::Writer;
use std::{ffi::c_void, sync::mpsc, thread::JoinHandle};

type Reply = mpsc::SyncSender<Result<Vec<u8>, i32>>;
struct Command {
    bytes: Vec<u8>,
    reply: Reply,
}

/// `export_async_module!` 的 ABI 实例；不持有跨线程 Rust 业务状态。
#[doc(hidden)]
pub struct IoModule {
    sender: Option<tokio::sync::mpsc::UnboundedSender<Command>>,
    thread: Option<JoinHandle<()>>,
}
impl IoModule {
    /// 在模块自己的线程建立 Tokio reactor 与 LocalSet 后构造业务实例。
    pub fn create(factory: fn() -> Module) -> Result<Self, String> {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let (ready, response) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("composition-module-io".into())
            .spawn(move || run(factory, receiver, ready))
            .map_err(|error| error.to_string())?;
        match response.recv() {
            Ok(Ok(())) => Ok(Self {
                sender: Some(sender),
                thread: Some(thread),
            }),
            result => {
                drop(sender);
                let _ = thread.join();
                Err(match result {
                    Ok(Err(error)) => error,
                    _ => "模块 I/O 线程初始化失败".into(),
                })
            }
        }
    }

    /// 复制 ABI 输入后交给执行线程；仅等待单次 SDK 轮询和编码。
    ///
    /// # Safety
    /// 输入、writer 和 user 须满足 `sdk::step` 的相同借用约束。
    pub unsafe fn step(
        &self,
        input: *const u8,
        length: usize,
        writer: Writer,
        user: *mut c_void,
    ) -> i32 {
        if input.is_null() || length > crate::codec::MAX_FRAME_BYTES {
            return -1;
        }
        // SAFETY: ABI 调用者保证本次调用期间输入连续可读。
        let bytes =
            unsafe { std::slice::from_raw_parts(input, length) }.to_vec();
        let (reply, response) = mpsc::sync_channel(1);
        let Some(sender) = &self.sender else {
            return -4;
        };
        if sender.send(Command { bytes, reply }).is_err() {
            return -4;
        }
        match response.recv() {
            Ok(Ok(bytes)) => {
                // SAFETY: 完整输出由本线程拥有，writer 同步复制一次。
                unsafe { writer(user, bytes.as_ptr(), bytes.len()) };
                0
            }
            Ok(Err(code)) => code,
            Err(_) => -4,
        }
    }
}
impl Drop for IoModule {
    fn drop(&mut self) {
        // 关闭队列后先析构 Module，再退出 LocalSet/reactor，最后等待 TLS。
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    factory: fn() -> Module,
    mut receiver: tokio::sync::mpsc::UnboundedReceiver<Command>,
    ready: mpsc::SyncSender<Result<(), String>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(error.to_string()));
            return;
        }
    };
    runtime.block_on(tokio::task::LocalSet::new().run_until(async move {
        let mut module = factory();
        if ready.send(Ok(())).is_err() {
            return;
        }
        while let Some(command) = receiver.recv().await {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let request =
                        crate::codec::decode(&command.bytes).map_err(|_| -2)?;
                    let response = module.step(request);
                    module.encode_response(&response).map_err(|_| -3)
                }))
                .unwrap_or(Err(-4));
            let _ = command.reply.send(result);
            // 持续入队也给 spawn_local 和 reactor 留下调度机会。
            tokio::task::yield_now().await;
        }
    }));
}

/// 为需要 Tokio 网络、进程或 `spawn_local` 的模块导出 ABI v2。
///
/// 工厂和业务状态只在模块 I/O 线程创建。宿主应使用隔离加载入口，
/// 避免同步 ABI 排队占用 UI。destroy 等待模块线程和 TLS 完整退出。
/// 此宏只提供 I/O reactor，不创建组合内核或 Application。
#[macro_export]
macro_rules! export_async_module {
    ($factory:path) => {
        unsafe extern "C" fn composition_create() -> *mut ::std::ffi::c_void {
            ::std::panic::catch_unwind(|| {
                $crate::sdk::IoModule::create($factory)
                    .map(|module| Box::into_raw(Box::new(module)).cast())
                    .unwrap_or(::std::ptr::null_mut())
            })
            .unwrap_or(::std::ptr::null_mut())
        }
        unsafe extern "C" fn composition_step(
            state: *mut ::std::ffi::c_void,
            input: *const u8,
            length: usize,
            writer: $crate::abi::Writer,
            user: *mut ::std::ffi::c_void,
        ) -> i32 {
            if state.is_null() {
                return -1;
            }
            ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| {
                // SAFETY: create 生成的实例由宿主串行访问。
                unsafe {
                    (&*state.cast::<$crate::sdk::IoModule>())
                        .step(input, length, writer, user)
                }
            }))
            .unwrap_or(-4)
        }
        unsafe extern "C" fn composition_destroy(
            state: *mut ::std::ffi::c_void,
        ) {
            let _ = ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(
                || {
                    if !state.is_null() {
                        // SAFETY: 原始 Box 仅归还一次；Drop 等待模块线程 TLS。
                        unsafe {
                            drop(Box::from_raw(
                                state.cast::<$crate::sdk::IoModule>(),
                            ))
                        };
                    }
                },
            ));
        }
        #[unsafe(no_mangle)]
        /// 返回库生命周期内地址稳定的 ABI v2 函数表。
        pub extern "C" fn composition_module_v2()
        -> *const $crate::abi::NativeApi {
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

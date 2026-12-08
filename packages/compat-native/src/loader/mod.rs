//! 稳定C ABI的宿主侧会话与代码租约
//!
//! 模块只交换Wire消息，不跨库传Rust所有权。Session持有库与实例，GuestLease固定对象目标；
//! ABI或清理故障保留Session，宁可暴露Faulted也不能卸载仍可能被调用的代码
use crate::{
    Capability, Wire,
    abi::*,
    wire::{Request, Response},
};
mod codec;
#[cfg(all(test, unix))]
mod delegation_tests;
#[cfg(test)]
mod frame_tests;
#[cfg(test)]
mod pending_tests;
mod shared_calls;
mod worker;
use codec::{decode, encode};
use composition_compat::{
    Backend, Contract, Definition, Effect, Endpoint, Error, GuestContext,
    LocalExecutor, Object, Result, Value,
};
use libloading::Library;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::c_void,
    path::Path,
    rc::{Rc, Weak},
    sync::Arc,
};

/// 已加载代码及其公开契约；卸载还须等待会话、对象与逆操作释放代码租约
#[derive(Clone)]
pub struct NativeLibrary {
    code: Code,
    contract: Rc<Contract>,
    sessions: Rc<RefCell<Vec<Weak<Session>>>>,
}

/// 退役映像的弱观察句柄；实际代码保活仍归在途Session及对象租约。
#[derive(Clone)]
pub struct WeakNativeLibrary {
    code: WeakCode,
    contract: Rc<Contract>,
    sessions: Rc<RefCell<Vec<Weak<Session>>>>,
}

#[derive(Clone)]
enum WeakCode {
    Local(Weak<LocalCode>),
    Isolated(Weak<worker::Client>),
}

impl WeakNativeLibrary {
    /// 仅在真实代码租约仍存在时取得观察快照，查询结束即释放本次观察。
    pub fn upgrade(&self) -> Option<NativeLibrary> {
        let code = match &self.code {
            WeakCode::Local(code) => Code::Local(code.upgrade()?),
            WeakCode::Isolated(code) => Code::Isolated(code.upgrade()?),
        };
        Some(NativeLibrary {
            code,
            contract: self.contract.clone(),
            sessions: self.sessions.clone(),
        })
    }
}
#[derive(Clone)]
enum Code {
    Local(Rc<LocalCode>),
    Isolated(Rc<worker::Client>),
}
struct LocalCode {
    _library: Arc<Library>,
    api: *const NativeApi,
    artifact: Option<Arc<tempfile::TempPath>>,
}
enum Transport {
    Local {
        code: Rc<LocalCode>,
        state: *mut c_void,
    },
    Isolated(worker::RemoteSession),
}
struct Session {
    scope: Rc<RefCell<Scope>>,
    objects: RefCell<BTreeMap<u64, Weak<GuestLease>>>,
    descriptors: RefCell<BTreeMap<u64, String>>,
    transport: Transport,
    next: Cell<u64>,
    // 故障时有意自持有，阻止释放状态不明的模块；不是普通缓存或可随意破除的循环
    fault: RefCell<Option<Rc<Session>>>,
}
struct GuestLease {
    session: Rc<Session>,
    target: u64,
}
/// ABI v2 没有模块就绪通知；只对同一请求的连续 Pending 有界退避。
/// worker 的 oneshot 仍负责每次真实 step 完成后的即时唤醒。
struct PendingWait {
    millis: u64,
}
impl PendingWait {
    const MAX_MILLIS: u64 = 32;

    fn new() -> Self {
        Self { millis: 1 }
    }

    fn observe(&mut self, response: &Response) -> std::time::Duration {
        if !matches!(response, Response::Pending {}) {
            self.millis = 1;
            return std::time::Duration::ZERO;
        }
        let delay = std::time::Duration::from_millis(self.millis);
        self.millis = (self.millis * 2).min(Self::MAX_MILLIS);
        delay
    }
}
impl Drop for GuestLease {
    fn drop(&mut self) {
        if self.target != 0 {
            self.session.release(self.target);
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: Session 唯一拥有 state，_library 在析构体返回后才释放；
        // 无对象/请求/回执持有 Session 时才进入此处，故障自持有会阻止销毁
        if let Transport::Local { code, state } = &self.transport {
            unsafe { ((*code.api).destroy)(*state) }
        }
    }
}
impl Session {
    fn checked_step(self: &Rc<Self>, request: &Request) -> Result<Response> {
        let result = self.step(request);
        if result.is_err() {
            *self.fault.borrow_mut() = Some(self.clone());
        }
        result
    }
    fn new(code: Rc<LocalCode>) -> Result<Rc<Self>> {
        // SAFETY: api 已由可信入口验证版本，library 在 Session 内继续保活
        let state = unsafe { ((*code.api).create)() };
        if state.is_null() {
            return Err(Error::Script("原生模块创建失败".into()));
        }
        Ok(Rc::new(Self {
            scope: Rc::new(RefCell::new(Scope::default())),
            objects: RefCell::new(BTreeMap::new()),
            descriptors: RefCell::new(BTreeMap::new()),
            transport: Transport::Local { code, state },
            next: Cell::new(1),
            fault: RefCell::new(None),
        }))
    }
    fn step(&self, request: &Request) -> Result<Response> {
        let Transport::Local { code, state } = &self.transport else {
            return Err(Error::NativeProtocol("隔离实例需要异步step".into()));
        };
        let input = crate::codec::encode(request)
            .map_err(|e| Error::NativeProtocol(e.to_string()))?;
        let mut output = FrameOutput::default();
        // SAFETY: 同线程同步 step，无跨 await 的实例借用；输入及输出收集器
        // 均在调用返回前有效，动态库由当前 Session 保留
        let code = unsafe {
            ((*code.api).step)(
                *state,
                input.as_ptr(),
                input.len(),
                copy_output,
                (&mut output as *mut FrameOutput).cast(),
            )
        };
        if code != 0 {
            return Err(Error::NativeAbi(code));
        }
        if output.invalid || !output.written {
            return Err(Error::NativeProtocol("无效或重复的writer输出".into()));
        }
        crate::codec::decode(&output.bytes)
            .map_err(|e| Error::NativeProtocol(e.to_string()))
    }
    async fn request(self: &Rc<Self>, request: &Request) -> Result<Response> {
        let result = match &self.transport {
            Transport::Local { .. } => self.checked_step(request),
            Transport::Isolated(remote) => remote.step(request).await,
        };
        if result.is_err() {
            *self.fault.borrow_mut() = Some(self.clone());
        }
        result
    }
    fn release(self: &Rc<Self>, target: u64) {
        let request = Request::Release { target };
        let result = match &self.transport {
            Transport::Local { .. } => self.checked_step(&request).map(|_| ()),
            Transport::Isolated(remote) => remote.release(request),
        };
        if result.is_err() {
            *self.fault.borrow_mut() = Some(self.clone());
        }
    }
    async fn run(
        self: Rc<Self>,
        context: GuestContext,
        request: Request,
        scope: Rc<RefCell<Scope>>,
        executor: LocalExecutor,
        owner: composition_core::ActivationOwner,
    ) -> Result<Effect> {
        let id = match request {
            Request::Start { request, .. } | Request::Undo { request, .. } => {
                request
            }
            _ => return Err(Error::Script("无效启动请求".into())),
        };
        let mut response = self.request(&request).await?;
        let mut pending = PendingWait::new();
        loop {
            // HostCall/Resume 表示真实进度；回调之后恢复短等待。
            // 状态仅归本请求所有，长 pump 不拖慢新调用和清理。
            let delay = pending.observe(&response);
            match response {
                Response::Pending {} => {
                    tokio::time::sleep(delay).await;
                    response =
                        self.request(&Request::Poll { request: id }).await?;
                }
                Response::HostCall {
                    target,
                    method,
                    arguments,
                } => {
                    if target == 0 && method == "$invoke_shared" {
                        let result = self
                            .invoke_guest(
                                &context, arguments, &scope, &executor, &owner,
                            )
                            .await;
                        response = self
                            .request(&Request::Resume {
                                request: id,
                                result,
                            })
                            .await?;
                        continue;
                    }
                    if target == 0 && method == "$sleep" {
                        let result = match arguments.as_slice() {
                            [Wire::Unsigned(ms)] if *ms <= 86_400_000 => {
                                tokio::time::sleep(
                                    std::time::Duration::from_millis(*ms),
                                )
                                .await;
                                Ok(Wire::Null)
                            }
                            _ => Err("sleep需要不超过24小时的毫秒数".into()),
                        };
                        response = self
                            .request(&Request::Resume {
                                request: id,
                                result,
                            })
                            .await?;
                        continue;
                    }
                    if method == "$release" {
                        let removed =
                            { scope.borrow_mut().handles.remove(&target) };
                        drop(removed);
                        response = self
                            .request(&Request::Resume {
                                request: id,
                                result: Ok(Wire::Null),
                            })
                            .await?;
                        continue;
                    }
                    // 克隆能力后立即结束表借用；回调可能重入同一实例/目录
                    let capability =
                        scope.borrow().handles.get(&target).cloned();
                    let result = match capability {
                        Some(value) => {
                            async {
                                let args = arguments
                                    .into_iter()
                                    .map(|v| {
                                        decode(
                                            v, &self, &scope, &executor, &owner,
                                        )
                                    })
                                    .collect::<Result<Vec<_>>>()?;
                                match value {
                                    Value::Object(object) => {
                                        object
                                            .invoke(&context, &method, args)
                                            .await
                                    }
                                    Value::Handle(endpoint)
                                        if method == "$call"
                                            && args.len() == 1 =>
                                    {
                                        context
                                            .invoke(
                                                endpoint,
                                                args.into_iter()
                                                    .next()
                                                    .unwrap(),
                                            )
                                            .await
                                    }
                                    _ => Err(Error::ValueType(
                                        "callable host capability",
                                    )),
                                }
                            }
                            .await
                        }
                        None => Err(Error::Closed),
                    };
                    let result = match result {
                        Ok(value) => {
                            self.encode_delegated(
                                value, &context, &scope, &executor,
                            )
                            .await
                        }
                        Err(error) => Err(error),
                    }
                    .map_err(|e| e.to_string());
                    response = self
                        .request(&Request::Resume {
                            request: id,
                            result,
                        })
                        .await?;
                }
                Response::Complete { result, receipt } => {
                    // 解码失败也不能丢回执；先保留失败结果，再构造同 Session
                    // 上的一次性 undo，让内核登记清理后才向调用者暴露错误
                    let value =
                        result.map_err(crate::shared::error::decode).and_then(
                            |v| decode(v, &self, &scope, &executor, &owner),
                        );
                    let undo = receipt.map(|receipt| {
                        let session = self.clone();
                        Box::new(move |context| {
                            let session = session.clone();
                            Box::pin(async move {
                                let id = session.id();
                                let result = session
                                    .clone()
                                    .run(
                                        context,
                                        Request::Undo {
                                            request: id,
                                            receipt,
                                        },
                                        scope,
                                        executor,
                                        owner,
                                    )
                                    .await;
                                match result {
                                    Ok(effect) => {
                                        if effect.undo.is_some() {
                                            *session.fault.borrow_mut() =
                                                Some(session.clone());
                                            return Err(Error::Script(
                                                "逆操作不能再次产生回执".into(),
                                            ));
                                        }
                                        if effect.value.is_err() {
                                            *session.fault.borrow_mut() =
                                                Some(session.clone());
                                        }
                                        effect.value.map(|_| ())
                                    }
                                    Err(error) => {
                                        *session.fault.borrow_mut() =
                                            Some(session.clone());
                                        Err(error)
                                    }
                                }
                            })
                                as composition_compat::LocalFuture<Result<()>>
                        })
                            as composition_compat::LocalUndo
                    });
                    return Ok(Effect { value, undo });
                }
                _ => {
                    *self.fault.borrow_mut() = Some(self.clone());
                    return Err(Error::Script(
                        "不符合调用状态的原生响应".into(),
                    ));
                }
            }
        }
    }
    fn id(&self) -> u64 {
        let id = self.next.get();
        self.next
            .set(id.checked_add(1).expect("native request exhausted"));
        id
    }
}
#[derive(Default)]
struct FrameOutput {
    bytes: Vec<u8>,
    written: bool,
    invalid: bool,
}
/// 同步复制模块输出；只记录故障，不在 C 回调边界展开错误
///
/// # Safety
/// user 必须指向当前 step 的独占 FrameOutput。非空 bytes 必须指向回调期间
/// 可读的 length 字节；可信模块不得保存 user 或并发调用 writer
unsafe extern "C" fn copy_output(
    user: *mut c_void,
    bytes: *const u8,
    length: usize,
) {
    // SAFETY: Session::step 传入栈上唯一收集器，模块遵守同步 writer 合同
    let output = unsafe { &mut *user.cast::<FrameOutput>() };
    if output.written
        || length > crate::codec::MAX_FRAME_BYTES
        || bytes.is_null()
    {
        output.invalid = true;
        return;
    }
    output.written = true;
    // SAFETY: 上面排除了空指针和超限，可信模块保证剩余指针范围可读
    output.bytes.extend_from_slice(unsafe {
        std::slice::from_raw_parts(bytes, length)
    });
}
impl NativeLibrary {
    /// 创建仅观察的弱句柄，避免管理清单延长已退役代码的生命期。
    pub fn downgrade(&self) -> WeakNativeLibrary {
        WeakNativeLibrary {
            code: match &self.code {
                Code::Local(code) => WeakCode::Local(Rc::downgrade(code)),
                Code::Isolated(code) => WeakCode::Isolated(Rc::downgrade(code)),
            },
            contract: self.contract.clone(),
            sessions: self.sessions.clone(),
        }
    }

    /// 从模块专属线程加载、探测并保持不可变代码映像。
    ///
    /// 实例经object_async创建。同步C调用期间宿主可响应取消，执行线程
    /// 须等调用返回后排空；本接口没有强杀或提前卸载语义。
    /// # Safety
    /// 模块及加载/卸载钩子必须可信，遵守NativeApi同线程与所有权合同。
    pub async unsafe fn open_isolated(
        path: impl AsRef<Path>,
        expected_sha256: Option<&str>,
    ) -> Result<Self> {
        // SAFETY: 信任由调用者负责；线程从创建起独占所有模块状态。
        let (client, contract) = unsafe {
            worker::Client::open(
                path.as_ref().to_owned(),
                expected_sha256.map(str::to_owned),
            )
            .await?
        };
        Ok(Self {
            code: Code::Isolated(client),
            contract: Rc::new(contract),
            sessions: Rc::new(RefCell::new(Vec::new())),
        })
    }

    /// 排空此前提交的ABI步骤与Release/销毁，保留故障实例代码租约。
    /// 此屏障只等待模块队列，调用方仍须关闭真实core作用域。
    pub async fn drain(&self) -> Result<()> {
        if let Code::Isolated(client) = &self.code {
            client.drain().await?;
        }
        Ok(())
    }

    /// 等待本宿主线程已释放最后租约的隔离模块完成TLS析构与映像回收。
    ///
    /// 调用方须先排空core作用域并释放宿主所有权根。仍被对象或故障钉住的
    /// 模块保持原有租约；此入口只等待已经退役的回收线程。
    /// 返回的等待future固定在当前宿主线程，不能跨执行线程转交。
    pub async fn finish_retired() -> Result<()> {
        worker::finish_retired().await
    }

    /// 在代码所属线程创建实例，宿主对象与能力表留在原LocalSet。
    pub async fn object_async(
        &self,
        executor: &LocalExecutor,
        owner: GuestContext,
    ) -> Result<Object> {
        let Code::Isolated(client) = &self.code else {
            return self.object(executor, owner);
        };
        let remote = client.create().await?;
        let session = Rc::new(Session {
            scope: Rc::new(RefCell::new(Scope::default())),
            objects: RefCell::new(BTreeMap::new()),
            descriptors: RefCell::new(BTreeMap::new()),
            transport: Transport::Isolated(remote),
            next: Cell::new(1),
            fault: RefCell::new(None),
        });
        self.sessions
            .borrow_mut()
            .retain(|session| session.strong_count() > 0);
        self.sessions.borrow_mut().push(Rc::downgrade(&session));
        guest_object(
            session,
            0,
            (*self.contract).clone(),
            executor.clone(),
            owner.core_owner(),
        )
    }

    /// 加载 path 指定的可信库，用临时探测实例读取并校验根契约
    ///
    /// 缺入口/坏封包返回 NativeProtocol，版本不符返回 UnsupportedAbi，
    /// 加载或创建失败返回 Script，契约错误原样传播。不会启动业务激活
    ///
    /// # Safety
    /// 动态库（包括加载/卸载钩子）必须可信，并遵守 NativeApi 的指针有效期、
    /// 同线程非阻塞 step、分配者释放及 panic 隔离契约。版本号不是安全证明
    pub unsafe fn open(path: impl AsRef<Path>) -> Result<Self> {
        // SAFETY: 调用者承诺该动态库及其加载/卸载钩子可信
        let library = Arc::new(
            unsafe { Library::new(path.as_ref()) }
                .map_err(|e| Error::Script(e.to_string()))?,
        );
        worker::retain_library(&library);
        // SAFETY: 可信模块导出的符号类型与 ABI Entry 一致
        let entry = match unsafe {
            library.get::<Entry>(b"composition_module_v2\0")
        } {
            Ok(entry) => entry,
            Err(error) => {
                // SAFETY: 只探测旧符号存在性，不读取或调用旧函数表
                if unsafe { library.get::<Entry>(b"composition_module_v1\0") }
                    .is_ok()
                {
                    return Err(Error::UnsupportedAbi(1));
                }
                return Err(Error::NativeProtocol(format!(
                    "缺少ABI v2入口: {error}"
                )));
            }
        };
        // SAFETY: 库句柄仍存活，入口签名由可信模块保证
        let api = unsafe { entry() };
        if api.is_null() {
            return Err(Error::NativeProtocol("空ABI入口".into()));
        }
        // SAFETY: 已排除空指针，可信入口保证表在库生命周期内有效
        let version = unsafe { (*api).version };
        if version != ABI_VERSION {
            return Err(Error::UnsupportedAbi(version));
        }
        let code = Rc::new(LocalCode {
            _library: library,
            api,
            artifact: None,
        });
        let probe = Session::new(code.clone())?;
        let Response::Description { contract } =
            probe.step(&Request::Describe {})?
        else {
            return Err(Error::InvalidContract("原生模块没有描述".into()));
        };
        contract.validate()?;
        drop(probe);
        Ok(Self {
            code: Code::Local(code),
            contract: Rc::new(contract),
            sessions: Rc::new(RefCell::new(Vec::new())),
        })
    }
    /// 为自包含模块创建不可变代码映像，避免同路径重编译覆盖在途代码或被dlopen复用
    /// 映像随最后一个代码租约释放；相对原目录的动态依赖应使用open自行管理部署
    ///
    /// 复制文件超限、不是常规文件或复制期间元数据变化返回 NativeProtocol；
    /// 加载错误同 open。故障 Session 会连同私有映像保留，不强行删除在用代码
    /// # Safety
    /// 模块必须可信，且遵守与open相同的ABI契约
    pub unsafe fn open_versioned(path: impl AsRef<Path>) -> Result<Self> {
        // SAFETY: 信任和ABI要求由本方法的调用者承担。
        unsafe { Self::open_versioned_inner(path.as_ref(), None) }
    }
    /// 先冻结并核对代码映像摘要，再加载任何模块入口或静态初始化代码。
    /// 摘要只绑定声明和字节，不是作者签名，也不使原生模块成为沙箱。
    /// # Safety
    /// 模块必须可信，且遵守与open相同的ABI契约。
    pub unsafe fn open_versioned_checked(
        path: impl AsRef<Path>,
        expected_sha256: &str,
    ) -> Result<Self> {
        if expected_sha256.len() != 64
            || !expected_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(Error::NativeProtocol("模块代码摘要格式无效".into()));
        }
        // SAFETY: 摘要核对不替代调用者对原生代码的信任。
        unsafe {
            Self::open_versioned_inner(path.as_ref(), Some(expected_sha256))
        }
    }
    /// 在路径、摘要与映像校验完成后加载模块。
    ///
    /// # Safety
    /// 模块必须可信，并遵守 `NativeApi` 的线程、所有权与卸载合同。
    unsafe fn open_versioned_inner(
        path: &Path,
        expected: Option<&str>,
    ) -> Result<Self> {
        use std::io::Read;
        let started = std::time::Instant::now();
        let initial = std::fs::metadata(path)
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        if !initial.is_file() || initial.len() > 64 * 1024 * 1024 {
            return Err(Error::NativeProtocol(
                "模块须为不超过64MiB的常规文件".into(),
            ));
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
        }
        let mut source = options
            .open(path)
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        let metadata = source
            .metadata()
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
            return Err(Error::NativeProtocol(
                "模块须为不超过64MiB的常规文件".into(),
            ));
        }
        let suffix = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| format!(".{extension}"))
            .unwrap_or_default();
        let mut image = tempfile::Builder::new()
            .prefix("composition-module-")
            .suffix(&suffix)
            .tempfile()
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        let copied = std::io::copy(
            &mut (&mut source).take(64 * 1024 * 1024 + 1),
            &mut image,
        )
        .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        let after = source
            .metadata()
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        if copied != metadata.len()
            || after.len() != metadata.len()
            || after.modified().ok() != metadata.modified().ok()
        {
            return Err(Error::NativeProtocol(
                "复制期间模块文件发生变化".into(),
            ));
        }
        let image = image.into_temp_path();
        tracing::debug!(
            target: "magumu_perf",
            event = "native_image_stage",
            stage = "copy",
            bytes = copied,
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        if let Some(expected) = expected {
            use sha2::{Digest, Sha256};
            let mut frozen = std::fs::File::open(&image)
                .map_err(|error| Error::NativeProtocol(error.to_string()))?;
            let mut digest = Sha256::new();
            let mut buffer = [0u8; 65536];
            loop {
                let count = frozen.read(&mut buffer).map_err(|error| {
                    Error::NativeProtocol(error.to_string())
                })?;
                if count == 0 {
                    break;
                }
                digest.update(&buffer[..count]);
            }
            if !format!("{:x}", digest.finalize())
                .eq_ignore_ascii_case(expected)
            {
                return Err(Error::NativeProtocol(
                    "模块冻结映像与配置声明摘要不一致".into(),
                ));
            }
        }
        tracing::debug!(
            target: "magumu_perf",
            event = "native_image_stage",
            stage = "hash",
            bytes = copied,
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        // SAFETY: 调用者对源模块的信任覆盖其私有副本，映像随后由租约保活
        let mut library = unsafe { Self::open(&image) }?;
        let Code::Local(code) = &mut library.code else {
            unreachable!()
        };
        let artifact = Arc::new(image);
        worker::retain_artifact(&artifact);
        Rc::get_mut(code).expect("探测实例已释放").artifact = Some(artifact);
        Ok(library)
    }
    /// 借用加载探测阶段已校验的根对象契约
    pub fn contract(&self) -> &Contract {
        &self.contract
    }
    /// 版本化加载的独占物理映像路径，供逐代观测卸载；不代表调用权限
    ///
    /// 普通 `open` 不创建私有副本，因此返回 `None`
    pub fn image_path(&self) -> Option<&Path> {
        match &self.code {
            Code::Local(code) => code
                .artifact
                .as_ref()
                .map(|artifact| artifact.as_ref().as_ref()),
            Code::Isolated(client) => Some(client.image_path()),
        }
    }
    /// 统计仍被对象、调用、逆操作或故障钉住的实例，不包含已释放的弱引用
    pub fn live_instances(&self) -> usize {
        if let Code::Isolated(client) = &self.code {
            return client.live_instances();
        }
        self.sessions
            .borrow()
            .iter()
            .filter(|s| s.strong_count() > 0)
            .count()
    }
    /// 无存活实例时释放本句柄；否则原样返回 Self，不能越过失败清理强卸载
    ///
    /// 成功不意味着其他 NativeLibrary 克隆也已释放，只释放本句柄的代码租约
    pub fn try_close(self) -> std::result::Result<(), Self> {
        if self.live_instances() != 0 {
            Err(self)
        } else {
            Ok(())
        }
    }
    /// 在 executor 上创建独立实例的根对象，绑定 owner 的代码代次
    ///
    /// 实例创建或对象导出失败返回错误；派生能力与逆操作会继续保活 Session。
    /// 这里只创建对象，不向 owner 的目录发布接口
    pub fn object(
        &self,
        executor: &LocalExecutor,
        owner: GuestContext,
    ) -> Result<Object> {
        let Code::Local(code) = &self.code else {
            return Err(Error::NativeProtocol(
                "隔离模块需要object_async".into(),
            ));
        };
        let session = Session::new(code.clone())?;
        self.sessions
            .borrow_mut()
            .retain(|session| session.strong_count() > 0);
        self.sessions.borrow_mut().push(Rc::downgrade(&session));
        guest_object(
            session,
            0,
            (*self.contract).clone(),
            executor.clone(),
            owner.core_owner(),
        )
    }
}
impl Backend for NativeLibrary {
    fn load(
        &self,
        executor: &LocalExecutor,
        _: &Definition,
    ) -> Result<Endpoint> {
        let library = self.clone();
        let executor = executor.clone();
        executor.clone().endpoint(move |ctx, _| {
            Box::pin(shared_calls::provide_root(
                library.clone(),
                executor.clone(),
                ctx,
            ))
        })
    }
}
#[derive(Default)]
struct Scope {
    next: u64,
    handles: BTreeMap<u64, Value>,
}
fn guest_callback(
    session: Rc<Session>,
    target: u64,
    executor: LocalExecutor,
    owner: composition_core::ActivationOwner,
) -> Result<Endpoint> {
    let lease = guest_lease(&session, target, "callable".into())?;
    executor.clone().endpoint(move |ctx, value| {
        Box::pin(shared_calls::invoke_callback(
            lease.clone(),
            ctx,
            value,
            executor.clone(),
            owner.clone(),
        ))
    })
}
fn guest_lease(
    session: &Rc<Session>,
    target: u64,
    fingerprint: String,
) -> Result<Rc<GuestLease>> {
    if session
        .descriptors
        .borrow()
        .get(&target)
        .is_some_and(|value| value != &fingerprint)
    {
        return Err(Error::ContractMismatch(
            "原生对象身份的描述发生变化".into(),
        ));
    }
    session.descriptors.borrow_mut().insert(target, fingerprint);
    let existing = session
        .objects
        .borrow()
        .get(&target)
        .and_then(Weak::upgrade);
    Ok(existing.unwrap_or_else(|| {
        let lease = Rc::new(GuestLease {
            session: session.clone(),
            target,
        });
        session
            .objects
            .borrow_mut()
            .insert(target, Rc::downgrade(&lease));
        lease
    }))
}
fn guest_object(
    session: Rc<Session>,
    target: u64,
    contract: Contract,
    executor: LocalExecutor,
    owner: composition_core::ActivationOwner,
) -> Result<Object> {
    // 所有能力委托归真实 caller 的清理作用域，允许跨请求保存，
    // 但不要求关闭整个 Application 才能打断同实例回传的 Session 环。
    let lease = guest_lease(&session, target, contract.fingerprint()?)?;
    let export = executor.clone();
    let object_owner = owner.clone();
    Object::export_owner(&export, owner, contract, move |ctx, method, args| {
        Box::pin(shared_calls::invoke_object(
            lease.clone(),
            ctx,
            method,
            args,
            executor.clone(),
            object_owner.clone(),
        ))
    })
}

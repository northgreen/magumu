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
#[cfg(test)]
mod frame_tests;
use codec::{decode, encode};
use composition_compat::{
    Backend, Contract, Definition, Effect, Endpoint, Error, GuestContext, LocalExecutor, Object,
    Result, Value,
};
use libloading::Library;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::c_void,
    path::Path,
    rc::{Rc, Weak},
};

/// 已加载代码及其公开契约；卸载还须等待会话、对象与逆操作释放代码租约
#[derive(Clone)]
pub struct NativeLibrary {
    library: Rc<Library>,
    api: *const NativeApi,
    contract: Rc<Contract>,
    sessions: Rc<RefCell<Vec<Weak<Session>>>>,
    artifact: Option<Rc<tempfile::TempPath>>,
}
struct Session {
    scope: Rc<RefCell<Scope>>,
    objects: RefCell<BTreeMap<u64, Weak<GuestLease>>>,
    descriptors: RefCell<BTreeMap<u64, String>>,
    _library: Rc<Library>,
    _artifact: Option<Rc<tempfile::TempPath>>,
    api: *const NativeApi,
    state: *mut c_void,
    next: Cell<u64>,
    // 故障时有意自持有，阻止释放状态不明的模块；不是普通缓存或可随意破除的循环
    fault: RefCell<Option<Rc<Session>>>,
}
struct GuestLease {
    session: Rc<Session>,
    target: u64,
}
impl Drop for GuestLease {
    fn drop(&mut self) {
        if self.target != 0 {
            let _ = self.session.checked_step(&Request::Release {
                target: self.target,
            });
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { ((*self.api).destroy)(self.state) }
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
    fn new(
        library: Rc<Library>,
        api: *const NativeApi,
        artifact: Option<Rc<tempfile::TempPath>>,
    ) -> Result<Rc<Self>> {
        let state = unsafe { ((*api).create)() };
        if state.is_null() {
            return Err(Error::Script("原生模块创建失败".into()));
        }
        Ok(Rc::new(Self {
            scope: Rc::new(RefCell::new(Scope::default())),
            objects: RefCell::new(BTreeMap::new()),
            descriptors: RefCell::new(BTreeMap::new()),
            _library: library,
            _artifact: artifact,
            api,
            state,
            next: Cell::new(1),
            fault: RefCell::new(None),
        }))
    }
    fn step(&self, request: &Request) -> Result<Response> {
        let input =
            crate::codec::encode(request).map_err(|e| Error::NativeProtocol(e.to_string()))?;
        let mut output = FrameOutput::default();
        let code = unsafe {
            ((*self.api).step)(
                self.state,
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
        crate::codec::decode(&output.bytes).map_err(|e| Error::NativeProtocol(e.to_string()))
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
            Request::Start { request, .. } | Request::Undo { request, .. } => request,
            _ => return Err(Error::Script("无效启动请求".into())),
        };
        let mut response = self.checked_step(&request)?;
        loop {
            match response {
                Response::Pending {} => {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    response = self.checked_step(&Request::Poll { request: id })?;
                }
                Response::HostCall {
                    target,
                    method,
                    arguments,
                } => {
                    if target == 0 && method == "$sleep" {
                        let result = match arguments.as_slice() {
                            [Wire::Unsigned(ms)] if *ms <= 86_400_000 => {
                                tokio::time::sleep(std::time::Duration::from_millis(*ms)).await;
                                Ok(Wire::Null)
                            }
                            _ => Err("sleep需要不超过24小时的毫秒数".into()),
                        };
                        response = self.checked_step(&Request::Resume {
                            request: id,
                            result,
                        })?;
                        continue;
                    }
                    if method == "$release" {
                        scope.borrow_mut().handles.remove(&target);
                        response = self.checked_step(&Request::Resume {
                            request: id,
                            result: Ok(Wire::Null),
                        })?;
                        continue;
                    }
                    let capability = scope.borrow().handles.get(&target).cloned();
                    let result = match capability {
                        Some(value) => {
                            async {
                                let args = arguments
                                    .into_iter()
                                    .map(|v| decode(v, &self, &scope, &executor, &owner))
                                    .collect::<Result<Vec<_>>>()?;
                                match value {
                                    Value::Object(object) => {
                                        object.invoke(&context, &method, args).await
                                    }
                                    Value::Handle(endpoint)
                                        if method == "$call" && args.len() == 1 =>
                                    {
                                        context
                                            .invoke(endpoint, args.into_iter().next().unwrap())
                                            .await
                                    }
                                    _ => Err(Error::ValueType("callable host capability")),
                                }
                            }
                            .await
                        }
                        None => Err(Error::Closed),
                    };
                    let result = result
                        .and_then(|v| encode(v, &mut scope.borrow_mut()))
                        .map_err(|e| e.to_string());
                    response = self.checked_step(&Request::Resume {
                        request: id,
                        result,
                    })?;
                }
                Response::Complete { result, receipt } => {
                    let value = result
                        .map_err(Error::NativeRemote)
                        .and_then(|v| decode(v, &self, &scope, &executor, &owner));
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
                                            *session.fault.borrow_mut() = Some(session.clone());
                                            return Err(Error::Script(
                                                "逆操作不能再次产生回执".into(),
                                            ));
                                        }
                                        if effect.value.is_err() {
                                            *session.fault.borrow_mut() = Some(session.clone());
                                        }
                                        effect.value.map(|_| ())
                                    }
                                    Err(error) => {
                                        *session.fault.borrow_mut() = Some(session.clone());
                                        Err(error)
                                    }
                                }
                            })
                                as composition_compat::LocalFuture<Result<()>>
                        }) as composition_compat::LocalUndo
                    });
                    return Ok(Effect { value, undo });
                }
                _ => {
                    *self.fault.borrow_mut() = Some(self.clone());
                    return Err(Error::Script("不符合调用状态的原生响应".into()));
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
unsafe extern "C" fn copy_output(user: *mut c_void, bytes: *const u8, length: usize) {
    let output = unsafe { &mut *user.cast::<FrameOutput>() };
    if output.written || length > crate::codec::MAX_FRAME_BYTES || bytes.is_null() {
        output.invalid = true;
        return;
    }
    output.written = true;
    output
        .bytes
        .extend_from_slice(unsafe { std::slice::from_raw_parts(bytes, length) });
}
impl NativeLibrary {
    /// # Safety
    /// 动态库必须可信并遵守NativeApi内存、非阻塞step和panic隔离契约
    pub unsafe fn open(path: impl AsRef<Path>) -> Result<Self> {
        let library = Rc::new(
            unsafe { Library::new(path.as_ref()) }.map_err(|e| Error::Script(e.to_string()))?,
        );
        let entry = match unsafe { library.get::<Entry>(b"composition_module_v2\0") } {
            Ok(entry) => entry,
            Err(error) => {
                // Detect the old symbol without calling any old function table.
                if unsafe { library.get::<Entry>(b"composition_module_v1\0") }.is_ok() {
                    return Err(Error::UnsupportedAbi(1));
                }
                return Err(Error::NativeProtocol(format!("缺少ABI v2入口: {error}")));
            }
        };
        let api = unsafe { entry() };
        if api.is_null() {
            return Err(Error::NativeProtocol("空ABI入口".into()));
        }
        let version = unsafe { (*api).version };
        if version != ABI_VERSION {
            return Err(Error::UnsupportedAbi(version));
        }
        let probe = Session::new(library.clone(), api, None)?;
        let Response::Description { contract } = probe.step(&Request::Describe {})? else {
            return Err(Error::InvalidContract("原生模块没有描述".into()));
        };
        contract.validate()?;
        drop(probe);
        Ok(Self {
            library,
            api,
            contract: Rc::new(contract),
            sessions: Rc::new(RefCell::new(Vec::new())),
            artifact: None,
        })
    }
    /// 为自包含模块创建不可变代码映像，避免同路径重编译覆盖在途代码或被dlopen复用
    /// 映像随最后一个代码租约释放；相对原目录的动态依赖应使用open自行管理部署
    /// # Safety
    /// 模块必须可信，且遵守与open相同的ABI契约
    pub unsafe fn open_versioned(path: impl AsRef<Path>) -> Result<Self> {
        use std::io::Read;
        let path = path.as_ref();
        let mut source =
            std::fs::File::open(path).map_err(|error| Error::NativeProtocol(error.to_string()))?;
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
        let copied = std::io::copy(&mut (&mut source).take(64 * 1024 * 1024 + 1), &mut image)
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        let after = source
            .metadata()
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        if copied != metadata.len()
            || after.len() != metadata.len()
            || after.modified().ok() != metadata.modified().ok()
        {
            return Err(Error::NativeProtocol("复制期间模块文件发生变化".into()));
        }
        let image = image.into_temp_path();
        let mut library = unsafe { Self::open(&image) }?;
        library.artifact = Some(Rc::new(image));
        Ok(library)
    }
    pub fn contract(&self) -> &Contract {
        &self.contract
    }
    pub fn live_instances(&self) -> usize {
        self.sessions
            .borrow()
            .iter()
            .filter(|s| s.strong_count() > 0)
            .count()
    }
    pub fn try_close(self) -> std::result::Result<(), Self> {
        if self.live_instances() != 0 {
            Err(self)
        } else {
            Ok(())
        }
    }
    pub fn object(&self, executor: &LocalExecutor, owner: GuestContext) -> Result<Object> {
        let session = Session::new(self.library.clone(), self.api, self.artifact.clone())?;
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
    fn load(&self, executor: &LocalExecutor, _: &Definition) -> Result<Endpoint> {
        let library = self.clone();
        let executor = executor.clone();
        executor.clone().endpoint(move |ctx, _| {
            let library = library.clone();
            let executor = executor.clone();
            Box::pin(async move {
                let object = library.object(&executor, ctx.clone())?;
                ctx.provide_object(&executor, object).await?;
                Ok(Effect::read(Value::Null))
            })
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
        let lease = lease.clone();
        let session = lease.session.clone();
        let executor = executor.clone();
        let owner = owner.clone();
        Box::pin(async move {
            let _lease = lease;
            let _pin = owner.pin().await?;
            let scope = session.scope.clone();
            let value = encode(value, &mut scope.borrow_mut())?;
            let id = session.id();
            session
                .run(
                    ctx,
                    Request::Start {
                        request: id,
                        target,
                        method: "$call".into(),
                        arguments: vec![value],
                    },
                    scope,
                    executor,
                    owner,
                )
                .await
                .or_else(|error| Ok(Effect::failed(error, None)))
        })
    })
}
fn guest_lease(session: &Rc<Session>, target: u64, fingerprint: String) -> Result<Rc<GuestLease>> {
    if session
        .descriptors
        .borrow()
        .get(&target)
        .is_some_and(|value| value != &fingerprint)
    {
        return Err(Error::ContractMismatch("原生对象身份的描述发生变化".into()));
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
    let fingerprint = contract.fingerprint()?;
    if session
        .descriptors
        .borrow()
        .get(&target)
        .is_some_and(|s| s != &fingerprint)
    {
        return Err(Error::ContractMismatch("原生对象身份的描述发生变化".into()));
    }
    session.descriptors.borrow_mut().insert(target, fingerprint);
    let existing = session
        .objects
        .borrow()
        .get(&target)
        .and_then(Weak::upgrade);
    let lease = existing.unwrap_or_else(|| {
        let lease = Rc::new(GuestLease {
            session: session.clone(),
            target,
        });
        session
            .objects
            .borrow_mut()
            .insert(target, Rc::downgrade(&lease));
        lease
    });
    let export = executor.clone();
    let object_owner = owner.clone();
    Object::export_owner(&export, owner, contract, move |ctx, method, args| {
        let lease = lease.clone();
        let session = lease.session.clone();
        let executor = executor.clone();
        let owner = object_owner.clone();
        Box::pin(async move {
            let _lease = lease;
            let scope = session.scope.clone();
            let arguments = args
                .into_iter()
                .map(|v| encode(v, &mut scope.borrow_mut()))
                .collect::<Result<_>>()?;
            let id = session.id();
            session
                .run(
                    ctx,
                    Request::Start {
                        request: id,
                        target,
                        method,
                        arguments,
                    },
                    scope,
                    executor,
                    owner,
                )
                .await
                .or_else(|error| Ok(Effect::failed(error, None)))
        })
    })
}

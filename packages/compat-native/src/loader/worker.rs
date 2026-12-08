//! 每个模块一个执行线程：库、实例和模块TLS从创建起只在该线程访问。
//! 宿主保留真实能力、caller、owner pin与undo；跨线程只有拥有型ABI封包。
use super::*;
use std::{
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};
use tokio::sync::{Semaphore, mpsc, oneshot};

type Packet = std::result::Result<Vec<u8>, String>;
type Reply = oneshot::Sender<Packet>;

// 各动态库静态链接的Rust std拥有独立TLS析构表，跨表顺序没有保证。
// reaper等待执行线程join完成后才释放Send的OS库句柄，VM/Rc绝不迁移。
#[derive(Default)]
struct UnloadLease {
    libraries: Vec<Arc<Library>>,
    artifacts: Vec<Arc<tempfile::TempPath>>,
}
thread_local! {
    static UNLOAD: RefCell<Option<Arc<std::sync::Mutex<UnloadLease>>>> = const { RefCell::new(None) };
    static RETIRED: RefCell<Retired> = const {
        RefCell::new(Retired { pending: Vec::new(), failed: false })
    };
    static RETIRED_DRAIN: Rc<futures_util::lock::Mutex<()>> =
        Rc::new(futures_util::lock::Mutex::new(()));
}

struct Retired {
    pending: Vec<oneshot::Receiver<()>>,
    failed: bool,
}

/// 最后宿主租约释放后，记录执行线程及TLS实际回收的完成信号。
struct Retirement(Option<oneshot::Receiver<()>>);

impl Drop for Retirement {
    fn drop(&mut self) {
        if let Some(completion) = self.0.take() {
            // TLS析构时队列可能已退役；收据只是观察者，代码仍由reaper保活。
            let _ = RETIRED.try_with(|pending| {
                let mut queue = pending.borrow_mut();
                let mut failed = queue.failed;
                queue.pending.retain_mut(|receiver| {
                    match receiver.try_recv() {
                        Ok(()) => false,
                        Err(oneshot::error::TryRecvError::Empty) => true,
                        Err(oneshot::error::TryRecvError::Closed) => {
                            failed = true;
                            false
                        }
                    }
                });
                queue.failed = failed;
                queue.pending.push(completion);
            });
        }
    }
}

pub(super) async fn finish_retired() -> Result<()> {
    // Rc固定宿主线程；串行等待使多个观察者不会覆盖oneshot的唤醒者。
    let serial = RETIRED_DRAIN.with(Rc::clone);
    let _guard = serial.lock().await;
    // 收据留在拥有者线程中；取消等待不会丢失尚未完成的退役。
    std::future::poll_fn(poll_retired).await
}

#[cfg(test)]
mod retirement_tests;

fn poll_retired(context: &mut Context<'_>) -> Poll<Result<()>> {
    RETIRED.with(|pending| {
        let mut queue = pending.borrow_mut();
        let mut index = 0;
        while index < queue.pending.len() {
            match Pin::new(&mut queue.pending[index]).poll(context) {
                Poll::Pending => index += 1,
                Poll::Ready(result) => {
                    drop(queue.pending.swap_remove(index));
                    queue.failed |= result.is_err();
                }
            }
        }
        if !queue.pending.is_empty() {
            return Poll::Pending;
        }
        if std::mem::take(&mut queue.failed) {
            return Poll::Ready(Err(Error::NativeProtocol(
                "模块回收线程未确认完成".into(),
            )));
        }
        Poll::Ready(Ok(()))
    })
}
pub(super) fn retain_library(library: &Arc<Library>) {
    UNLOAD.with(|guard| {
        if let Some(lease) = guard.borrow().as_ref() {
            lease
                .lock()
                .expect("module unload lease")
                .libraries
                .push(library.clone());
        }
    });
}
pub(super) fn retain_artifact(artifact: &Arc<tempfile::TempPath>) {
    UNLOAD.with(|guard| {
        if let Some(lease) = guard.borrow().as_ref() {
            lease
                .lock()
                .expect("module unload lease")
                .artifacts
                .push(artifact.clone());
        }
    });
}

enum Command {
    Create {
        reply: Reply,
    },
    Step {
        instance: u64,
        bytes: Vec<u8>,
        reply: Option<Reply>,
    },
    Destroy {
        instance: u64,
    },
    Barrier {
        reply: Reply,
    },
}

pub(super) struct Client {
    sender: mpsc::UnboundedSender<Command>,
    image: PathBuf,
    live: Arc<AtomicUsize>,
    permits: Semaphore,
    _retirement: Retirement,
}
pub(super) struct RemoteSession {
    client: Rc<Client>,
    instance: u64,
}
impl Client {
    /// 入口、probe、create 均在新线程中执行，宿主从未创建可迁移的 VM 实例。
    ///
    /// # Safety
    /// 模块必须可信；调用方负责在返回后排空实例并释放代码租约。
    pub(super) async unsafe fn open(
        path: PathBuf,
        expected: Option<String>,
    ) -> Result<(Rc<Self>, Contract)> {
        let (sender, receiver) = mpsc::unbounded_channel();
        let (ready, opened) = oneshot::channel();
        let live = Arc::new(AtomicUsize::new(0));
        let worker_live = live.clone();
        let (completed, completion) = oneshot::channel();
        std::thread::Builder::new()
            .name("composition-unload".into())
            .spawn(move || {
                supervise(path, expected, receiver, ready, worker_live);
                // supervise已join执行线程并释放映像，之后才能确认退役。
                let _ = completed.send(());
            })
            .map_err(|error| Error::Script(error.to_string()))?;
        let retirement = Retirement(Some(completion));
        let (bytes, image) = opened
            .await
            .map_err(|_| disconnected())?
            .map_err(crate::shared::error::decode)?;
        let Response::Description { contract } =
            crate::codec::decode(&bytes)
                .map_err(|error| Error::NativeProtocol(error.to_string()))?
        else {
            return Err(Error::NativeProtocol("隔离模块缺少契约".into()));
        };
        contract.validate()?;
        Ok((
            Rc::new(Self {
                sender,
                image,
                live,
                permits: Semaphore::new(64),
                _retirement: retirement,
            }),
            contract,
        ))
    }
    pub(super) fn image_path(&self) -> &Path {
        &self.image
    }
    pub(super) fn live_instances(&self) -> usize {
        self.live.load(Ordering::Acquire)
    }
    pub(super) async fn create(self: &Rc<Self>) -> Result<RemoteSession> {
        let (reply, response) = oneshot::channel();
        self.sender
            .send(Command::Create { reply })
            .map_err(|_| disconnected())?;
        let bytes = receive(response).await?;
        let instance = u64::from_le_bytes(bytes.try_into().map_err(|_| {
            Error::NativeProtocol("隔离实例身份长度错误".into())
        })?);
        Ok(RemoteSession {
            client: self.clone(),
            instance,
        })
    }
    pub(super) async fn drain(&self) -> Result<()> {
        let (reply, response) = oneshot::channel();
        self.sender
            .send(Command::Barrier { reply })
            .map_err(|_| disconnected())?;
        receive(response).await.map(|_| ())
    }
}
impl RemoteSession {
    pub(super) async fn step(&self, request: &Request) -> Result<Response> {
        let _permit = self
            .client
            .permits
            .acquire()
            .await
            .map_err(|_| disconnected())?;
        let bytes = crate::codec::encode(request)
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        let (reply, response) = oneshot::channel();
        self.client
            .sender
            .send(Command::Step {
                instance: self.instance,
                bytes,
                reply: Some(reply),
            })
            .map_err(|_| disconnected())?;
        let bytes = receive(response).await?;
        crate::codec::decode(&bytes)
            .map_err(|error| Error::NativeProtocol(error.to_string()))
    }
    pub(super) fn release(&self, request: Request) -> Result<()> {
        let bytes = crate::codec::encode(&request)
            .map_err(|error| Error::NativeProtocol(error.to_string()))?;
        self.client
            .sender
            .send(Command::Step {
                instance: self.instance,
                bytes,
                reply: None,
            })
            .map_err(|_| disconnected())
    }
}
impl Drop for RemoteSession {
    fn drop(&mut self) {
        // FIFO保证先排空已提交Release，再销毁实例；绝不在宿主线程调用模块。
        let _ = self.client.sender.send(Command::Destroy {
            instance: self.instance,
        });
    }
}
async fn receive(response: oneshot::Receiver<Packet>) -> Result<Vec<u8>> {
    response
        .await
        .map_err(|_| disconnected())?
        .map_err(crate::shared::error::decode)
}
fn disconnected() -> Error {
    Error::NativeProtocol("模块执行线程已关闭".into())
}

type OpenReply =
    oneshot::Sender<std::result::Result<(Vec<u8>, PathBuf), String>>;
fn supervise(
    path: PathBuf,
    expected: Option<String>,
    receiver: mpsc::UnboundedReceiver<Command>,
    ready: OpenReply,
    live: Arc<AtomicUsize>,
) {
    let leases = Arc::new(std::sync::Mutex::new(UnloadLease::default()));
    let worker_leases = leases.clone();
    let worker = std::thread::Builder::new()
        .name("composition-native".into())
        .spawn(move || {
            UNLOAD.with(|guard| *guard.borrow_mut() = Some(worker_leases));
            run(path, expected, receiver, ready, live);
        });
    if let Ok(worker) = worker {
        let _ = worker.join();
    }
    // join包含模块TLS析构，之后才卸载代码及删除私有映像。
    drop(leases);
}
fn run(
    path: PathBuf,
    expected: Option<String>,
    receiver: mpsc::UnboundedReceiver<Command>,
    ready: OpenReply,
    live: Arc<AtomicUsize>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(crate::shared::error::encode(
                Error::Script(error.to_string()),
            )));
            return;
        }
    };
    runtime.block_on(
        tokio::task::LocalSet::new()
            .run_until(serve(path, expected, receiver, ready, live)),
    );
}
async fn serve(
    path: PathBuf,
    expected: Option<String>,
    mut receiver: mpsc::UnboundedReceiver<Command>,
    ready: OpenReply,
    live: Arc<AtomicUsize>,
) {
    // SAFETY: 外层入口已要求可信模块；所有库/VM对象都在当前线程创建及销毁。
    let loaded = unsafe {
        match expected {
            Some(expected) => {
                NativeLibrary::open_versioned_checked(path, &expected)
            }
            None => NativeLibrary::open_versioned(path),
        }
    };
    let library = match loaded {
        Ok(library) => library,
        Err(error) => {
            let _ = ready.send(Err(crate::shared::error::encode(error)));
            return;
        }
    };
    let description = crate::codec::encode(&Response::Description {
        contract: library.contract().clone(),
    })
    .map_err(|error| error.to_string());
    let opened = description.map(|bytes| {
        (bytes, library.image_path().expect("版本化映像").to_owned())
    });
    if ready.send(opened).is_err() {
        return;
    }
    let mut worker = Worker {
        library,
        sessions: BTreeMap::new(),
        next: 0,
        live,
    };
    while let Some(command) = receiver.recv().await {
        worker.dispatch(command);
    }
    // Faulted会话自持有代码，且live计数保留；禁止强制打破失败清理租约。
}
struct Worker {
    library: NativeLibrary,
    sessions: BTreeMap<u64, Rc<Session>>,
    next: u64,
    live: Arc<AtomicUsize>,
}
impl Worker {
    fn dispatch(&mut self, command: Command) {
        match command {
            Command::Create { reply } => self.create(reply),
            Command::Step {
                instance,
                bytes,
                reply,
            } => self.step(instance, bytes, reply),
            Command::Destroy { instance } => {
                if self
                    .sessions
                    .get(&instance)
                    .is_some_and(|s| s.fault.borrow().is_none())
                {
                    self.sessions.remove(&instance);
                    self.live.fetch_sub(1, Ordering::Release);
                }
            }
            Command::Barrier { reply } => {
                let _ = reply.send(Ok(Vec::new()));
            }
        }
    }
    fn create(&mut self, reply: Reply) {
        let Code::Local(code) = &self.library.code else {
            unreachable!()
        };
        match Session::new(code.clone()) {
            Ok(session) => {
                self.next = self
                    .next
                    .checked_add(1)
                    .expect("native instance exhausted");
                self.live.fetch_add(1, Ordering::Release);
                self.sessions.insert(self.next, session.clone());
                if reply.send(Ok(self.next.to_le_bytes().to_vec())).is_err() {
                    *session.fault.borrow_mut() = Some(session.clone());
                }
            }
            Err(error) => {
                let _ = reply.send(Err(crate::shared::error::encode(error)));
            }
        }
    }
    fn step(&self, instance: u64, bytes: Vec<u8>, reply: Option<Reply>) {
        let Some(session) = self.sessions.get(&instance) else {
            if let Some(reply) = reply {
                let _ = reply
                    .send(Err(crate::shared::error::encode(Error::Closed)));
            }
            return;
        };
        let result = crate::codec::decode::<Request>(&bytes)
            .map_err(|error| Error::NativeProtocol(error.to_string()))
            .and_then(|request| session.checked_step(&request))
            .and_then(|response| {
                crate::codec::encode(&response)
                    .map_err(|error| Error::NativeProtocol(error.to_string()))
            })
            .map_err(crate::shared::error::encode);
        if result.is_err() {
            *session.fault.borrow_mut() = Some(session.clone());
        }
        if let Some(reply) = reply
            && reply.send(result).is_err()
        {
            // 观察Future被取消后，模块仍可能已产生回执，必须钉住待审计实例。
            *session.fault.borrow_mut() = Some(session.clone());
        }
    }
}

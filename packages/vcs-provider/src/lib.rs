//! argv 提供者；状态与写操作共享仓库锁，输出和等待均有界。
mod backend;
mod services;
pub use backend::{Backend, RepositoryBackend};
pub use services::{install_backend, publish_directories};
mod command;
mod identity;
mod mutations;
mod path_json;
mod registry;
mod status;
use command::{run, text};
use composition_compat::{
    ExportObject,
    portable::{CallContext, ServiceObject},
};
use futures_util::future::LocalBoxFuture;
use magumu_tools_provider::vcs::*;
use registry::Registry;
use std::{cell::RefCell, collections::BTreeMap, path::Path};
use std::{path::PathBuf, rc::Rc};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// 可直接用于 `Module::from_component` 的无输入模块工厂。
/// 进程、仓库锁和后端实例仅在提供者一侧创建，C ABI 上传递目录 Object。
#[derive(composition_host::Component)]
#[component(portable, input_name="vcs.process_provider.inputs", contracts=provider_contracts(),exports=export_process_provider)]
pub struct ProcessProvider {}

fn provider_contracts() -> Vec<composition_compat::Contract> {
    vec![Directory::contract(), WritableDirectory::contract()]
}

fn export_process_provider(
    _provider: Rc<ProcessProvider>,
    context: CallContext,
) -> composition_compat::Result<Vec<ServiceObject>> {
    let backend: Rc<dyn Backend> = Rc::new(ProcessBackend::default());
    publish_directories(backend, context)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// 默认 Git/JJ 提供者；可由模块分支复用，宿主只保留同源契约。
#[derive(Default)]
pub struct ProcessBackend {
    locks: RefCell<BTreeMap<PathBuf, std::rc::Weak<Mutex<()>>>>,
}

struct ProcessRepository {
    root: PathBuf,
    kind: Kind,
    registry: Registry,
    lock: Rc<Mutex<()>>,
}
impl Backend for ProcessBackend {
    fn open(
        &self,
        path: PathBuf,
    ) -> LocalBoxFuture<'_, Result<Option<Rc<dyn RepositoryBackend>>>> {
        Box::pin(async move {
            let root = discover(&path)?;
            let Some((root, kind)) = root else {
                return Ok(None);
            };
            let store = repository_store(&root, kind).await?;
            let lock = self.repository_lock(&store);
            let repository: Rc<dyn RepositoryBackend> =
                Rc::new(ProcessRepository {
                    root,
                    kind,
                    registry: Registry::new(store),
                    lock,
                });
            Ok(Some(repository))
        })
    }
}
impl ProcessBackend {
    fn repository_lock(&self, store: &Path) -> Rc<Mutex<()>> {
        let mut locks = self.locks.borrow_mut();
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(store).and_then(std::rc::Weak::upgrade) {
            return lock;
        }
        let lock = Rc::new(Mutex::new(()));
        locks.insert(store.to_owned(), Rc::downgrade(&lock));
        lock
    }
}

fn discover(path: &Path) -> Result<Option<(PathBuf, Kind)>> {
    let path = path.canonicalize().map_err(|_| Failure::InvalidPath)?;
    if !path.is_dir() {
        return Err(Failure::InvalidPath);
    }
    // 最近的仓库是边界；只有同一目录的双标记使用 JJ 优先级。
    for root in path.ancestors() {
        if root.join(".jj").exists() {
            return Ok(Some((root.to_owned(), Kind::Jujutsu)));
        }
        if root.join(".git").exists() {
            return Ok(Some((root.to_owned(), Kind::Git)));
        }
    }
    Ok(None)
}

async fn repository_store(root: &Path, kind: Kind) -> Result<PathBuf> {
    if kind == Kind::Git {
        let marker = root.join(".git");
        let gitdir = if marker.is_dir() {
            marker
        } else {
            root.join(metadata_path(&marker, b"gitdir: ")?)
        }
        .canonicalize()
        .map_err(command::io)?;
        let common = gitdir.join("commondir");
        return if common.try_exists().map_err(command::io)? {
            gitdir
                .join(metadata_path(&common, b"")?)
                .canonicalize()
                .map_err(command::io)
        } else {
            Ok(gitdir)
        };
    }
    let path = root.join(".jj/repo");
    if path.is_dir() {
        return path.canonicalize().map_err(command::io);
    }
    root.join(".jj")
        .join(metadata_path(&path, b"")?)
        .canonicalize()
        .map_err(command::io)
}

fn metadata_path(path: &Path, prefix: &[u8]) -> Result<PathBuf> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(command::io)?;
    let mut bytes = vec![];
    file.take(131073)
        .read_to_end(&mut bytes)
        .map_err(command::io)?;
    if bytes.len() > 131072 {
        return Err(Failure::InvalidOutput);
    }
    let bytes = bytes.strip_prefix(prefix).ok_or(Failure::InvalidOutput)?;
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    #[cfg(windows)]
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(Failure::InvalidOutput);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes.to_vec()).into())
    }
    #[cfg(windows)]
    {
        Ok(PathBuf::from(text(bytes)?))
    }
}

impl RepositoryBackend for ProcessRepository {
    fn status_with_cancel(
        &self,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>> {
        Box::pin(async move {
            let _guard = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Failure::Cancelled),
                guard = self.lock.lock() => guard,
            };
            self.read_status(&cancel).await
        })
    }
    fn list(&self) -> LocalBoxFuture<'_, Result<Vec<Workspace>>> {
        Box::pin(async move {
            let _guard = self.lock.lock().await;
            self.registry.list()
        })
    }
    fn create(
        &self,
        destination: PathBuf,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Workspace>> {
        Box::pin(self.create_workspace(destination, cancel))
    }
    fn commit(
        &self,
        message: String,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>> {
        Box::pin(self.commit_changes(message, cancel))
    }
    fn retire(
        &self,
        workspace: Workspace,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<()>> {
        Box::pin(self.retire_workspace(workspace, cancel))
    }
}

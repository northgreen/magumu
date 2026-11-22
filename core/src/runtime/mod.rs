mod commands;
mod discovery;
mod driver;
pub(crate) mod protocol;
mod state;

use crate::{Component, Error, FiberId, Result, Snapshot, View};
use protocol::Command;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// 已隔离激活的候选服务；expected精确绑定旧提供者身份及代次
#[derive(Clone)]
pub struct DiscoveryChange {
    pub key: crate::ServiceKey,
    pub view: View,
    pub expected: Option<crate::BindingId>,
    pub candidate: crate::BindingId,
}

#[derive(Clone, Debug)]
pub struct DiscoveryCommit {
    pub revision: u64,
    pub displaced: Vec<FiberId>,
}

/// Cloneable command handle. The driver owns accepted work independently of
/// callers. Call shutdown explicitly before dropping the enclosing Tokio runtime.
#[derive(Clone)]
pub struct Runtime {
    pub(crate) tx: mpsc::UnboundedSender<Command>,
    local: bool,
}
impl Runtime {
    pub async fn discovery_revision(&self) -> Result<u64> {
        self.request(Command::DiscoveryRevision).await
    }
    /// 同一个命令观察整批发现，避免多次单键查询跨过cutover边界
    pub async fn providers(
        &self,
        keys: Vec<crate::ServiceKey>,
        view: View,
    ) -> Result<Vec<Option<crate::BindingId>>> {
        self.request(|reply| Command::Providers(keys, view, reply))
            .await
    }
    /// 单写者一次校验并切换整批发现，失败不触碰旧实例或重跑旧工厂
    pub async fn cutover(
        &self,
        revision: u64,
        changes: Vec<DiscoveryChange>,
    ) -> Result<DiscoveryCommit> {
        self.request(|reply| Command::Cutover(revision, changes, reply))
            .await
    }
    pub fn same_instance(&self, other: &Self) -> bool {
        self.tx.same_channel(&other.tx)
    }
    /// Must be called inside a Tokio runtime.
    pub fn new() -> Self {
        Self::create(false)
    }
    /// Bind all kernel tasks to the current LocalSet. Must be created and used
    /// inside that LocalSet; no worker thread executes component operations.
    pub fn new_local() -> Self {
        Self::create(true)
    }
    fn create(local: bool) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let runtime = Self { tx, local };
        driver::Driver::start(runtime.clone(), rx);
        runtime
    }
    pub(crate) fn spawn<F>(&self, future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if self.local {
            tokio::task::spawn_local(future)
        } else {
            tokio::spawn(future)
        }
    }
    pub(crate) async fn request<T>(
        &self,
        command: impl FnOnce(protocol::Reply<T>) -> Command,
    ) -> Result<T> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(command(reply))
            .map_err(|_| Error::RuntimeClosed)?;
        response.await.map_err(|_| Error::RuntimeClosed)?
    }
    pub async fn insert(&self, component: Component, view: View) -> Result<FiberId> {
        self.request(|reply| Command::Insert {
            component,
            parent: None,
            view,
            reply,
        })
        .await
    }
    /// Monotone retirement request. Completion is observed via settle.
    pub async fn retire(&self, id: FiberId) -> Result<()> {
        self.request(|reply| Command::Retire(id, reply)).await
    }
    /// 只提交退役请求，不等待清理完成；用于同步撤销注册等入口
    pub fn request_retire(&self, id: FiberId) -> Result<()> {
        let (reply, _) = oneshot::channel();
        self.tx
            .send(Command::Retire(id, reply))
            .map_err(|_| Error::RuntimeClosed)
    }
    /// 请求退役后由驱动器自动移除已排空的所有权子树，故障实例仍保留
    pub fn request_dispose(&self, id: FiberId) -> Result<()> {
        self.tx
            .send(Command::Discard(id))
            .map_err(|_| Error::RuntimeClosed)
    }
    /// Revisions get a fresh identity. The old instance must be fully drained.
    pub async fn revise(&self, id: FiberId, component: Component, view: View) -> Result<FiberId> {
        let before = self.status().await?;
        let old = before.get(id).ok_or(Error::UnknownFiber(id))?;
        let parent = old.parent.map(|id| {
            let status = before.get(id).expect("registered parent");
            crate::BindingId {
                fiber: id,
                epoch: status.epoch,
            }
        });
        self.retire(id).await?;
        self.settle().await?;
        self.remove_tree(id).await?;
        self.request(|reply| Command::Insert {
            component,
            parent,
            view,
            reply,
        })
        .await
    }
    /// Remove only a retired, empty instance with no children.
    pub async fn remove(&self, id: FiberId) -> Result<()> {
        self.request(|reply| Command::Remove(id, reply)).await
    }
    /// Remove a drained ownership subtree, children before parents.
    pub async fn remove_tree(&self, id: FiberId) -> Result<()> {
        fn visit(id: FiberId, snapshot: &Snapshot, out: &mut Vec<FiberId>) {
            for child in snapshot.fibers.iter().filter(|f| f.parent == Some(id)) {
                visit(child.id, snapshot, out);
            }
            out.push(id);
        }
        let snapshot = self.status().await?;
        if snapshot.get(id).is_none() {
            return Err(Error::UnknownFiber(id));
        }
        let mut order = Vec::new();
        visit(id, &snapshot, &mut order);
        for id in order {
            self.remove(id).await?;
        }
        Ok(())
    }
    pub async fn status(&self) -> Result<Snapshot> {
        self.request(Command::Snapshot).await
    }
    /// 只查询可发现的提供者身份，不暴露裸服务值
    pub async fn provider(
        &self,
        key: crate::ServiceKey,
        view: View,
    ) -> Result<Option<crate::BindingId>> {
        self.request(|reply| Command::Provider(key.0, view, reply))
            .await
    }
    /// Missing/cyclic dependencies are quiet inactive states, not a wait for
    /// impossible activation. Faulted cleanup returns a structured error.
    pub async fn settle(&self) -> Result<Snapshot> {
        self.request(Command::Settle).await
    }
    /// Only times out observation. Accepted effects and inverses keep running.
    pub async fn settle_timeout(&self, duration: Duration) -> Result<Snapshot> {
        match tokio::time::timeout(duration, self.settle()).await {
            Ok(result) => result,
            Err(_) => Err(Error::TransitionStalled(self.status().await?)),
        }
    }
    pub async fn shutdown(&self) -> Result<Snapshot> {
        self.request(Command::Shutdown).await
    }
}
impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

//! 单写者运行时的命令门面；驱动器拥有已接受工作，调用者只拥有等待
//!
//! 声明插入后由driver解析目标、执行激活并发布；关闭须显式排空回执
mod commands;
mod discovery;
mod driver;
pub(crate) mod protocol;
mod state;
mod submission;

use crate::{Component, Error, FiberId, Result, Snapshot, View};
use protocol::Command;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

/// 已隔离激活的候选服务；expected精确绑定旧提供者身份及代次
#[derive(Clone)]
pub struct DiscoveryChange {
    /// 需要切换的原服务槽
    pub key: crate::ServiceKey,
    /// 对外发现所使用的目标域
    pub view: View,
    /// 准备时冻结的旧提供者，None表示预期空槽
    pub expected: Option<crate::BindingId>,
    /// 已在隔离域激活的候选代次
    pub candidate: crate::BindingId,
}

/// 原子切换发现后的确认；不表示旧实例的异步清理已经完成
#[derive(Clone, Debug)]
pub struct DiscoveryCommit {
    /// 切换完成后的发现修订
    pub revision: u64,
    /// 本批次触发退役的旧提供者实例
    pub displaced: Vec<FiberId>,
}

/// 可克隆命令句柄；丢弃句柄不替代shutdown，也不取消已接受工作
#[derive(Clone)]
pub struct Runtime {
    pub(crate) tx: mpsc::UnboundedSender<Command>,
    local: bool,
    pub(super) changes: watch::Sender<u64>,
    pub(super) lifecycle: watch::Sender<u64>,
}
impl Runtime {
    /// 订阅局部实例、在途调用与回执的生命周期变化，供宿主等待就绪/排空。
    /// 纯查询不会通知；先订阅后读取权威状态可避免等待边界丢失唤醒。
    pub fn subscribe_lifecycle(&self) -> watch::Receiver<u64> {
        self.lifecycle.subscribe()
    }
    /// 订阅服务图与提供者生命周期变化；查询及纯调用作用域不会自激通知。
    /// 订阅后仍须读取权威发现，通知仅用于合并唤醒，不携带服务能力。
    pub fn subscribe_discovery(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
    /// 查询注册及退役变化修订，供候选准备后乐观提交使用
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
    /// 单写者一次校验并切换整批发现，校验失败保留旧实例及原工厂
    ///
    /// 校验panic返回TaskPanicked并保留旧发现。附属apply违反无失败契约
    /// 时返回PublicationFault；此时槽已切换，候选保持Faulted及原回执，
    /// 附属发布屏障保持关闭，status可读取部分提交故障。
    pub async fn cutover(
        &self,
        revision: u64,
        changes: Vec<DiscoveryChange>,
    ) -> Result<DiscoveryCommit> {
        self.request(|reply| Command::Cutover(revision, changes, reply))
            .await
    }
    /// 判断两个句柄是否连接同一协调器
    pub fn same_instance(&self, other: &Self) -> bool {
        self.tx.same_channel(&other.tx)
    }
    /// 在当前Tokio运行时创建协调器；缺少运行时会panic
    pub fn new() -> Self {
        Self::create(false)
    }
    /// 将全部内核任务绑定当前LocalSet；必须在该LocalSet内创建和使用
    pub fn new_local() -> Self {
        Self::create(true)
    }
    fn create(local: bool) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (changes, _) = watch::channel(0);
        let (lifecycle, _) = watch::channel(0);
        let runtime = Self {
            tx,
            local,
            changes,
            lifecycle,
        };
        driver::Driver::start(runtime.clone(), rx);
        runtime
    }
    pub(crate) fn spawn<F>(
        &self,
        future: F,
    ) -> tokio::task::JoinHandle<F::Output>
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
    /// 注册顶层定义并预留输出槽，返回身份而不等待激活
    ///
    /// 冲突返回ProviderConflict；接受后取消观察不撤销注册
    pub async fn insert(
        &self,
        component: Component,
        view: View,
    ) -> Result<FiberId> {
        self.request(|reply| Command::Insert {
            component,
            parent: None,
            view,
            reply,
        })
        .await
    }
    /// 单调请求退役；返回只确认接受，清理完成通过settle观察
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
    /// 退役并排空旧树后插入新定义，分配新身份，不迁移业务状态
    ///
    /// 旧树清理或移除失败时返回错误，不运行新工厂
    pub async fn revise(
        &self,
        id: FiberId,
        component: Component,
        view: View,
    ) -> Result<FiberId> {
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
    /// 只移除已退役、排空且无子节点的实例，否则返回NotRemovable
    pub async fn remove(&self, id: FiberId) -> Result<()> {
        self.request(|reply| Command::Remove(id, reply)).await
    }
    /// 按子节点优先移除已排空树；不是原子操作，途中失败保留剩余节点
    pub async fn remove_tree(&self, id: FiberId) -> Result<()> {
        fn visit(id: FiberId, snapshot: &Snapshot, out: &mut Vec<FiberId>) {
            for child in snapshot.fibers.iter().filter(|f| f.parent == Some(id))
            {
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
    /// 单命令读取全树快照；关闭后返回RuntimeClosed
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
    /// 等待当前过渡安静；缺失或循环依赖可安静为Inactive，故障返回Faulted
    pub async fn settle(&self) -> Result<Snapshot> {
        self.request(Command::Settle).await
    }
    /// 仅限制观察时间，超时返回带快照的TransitionStalled，不中止资源工作
    pub async fn settle_timeout(&self, duration: Duration) -> Result<Snapshot> {
        match tokio::time::timeout(duration, self.settle()).await {
            Ok(result) => result,
            Err(_) => Err(Error::TransitionStalled(self.status().await?)),
        }
    }
    /// 请求全部实例退役并排空，成功关闭命令循环；Faulted不能报告干净关闭
    pub async fn shutdown(&self) -> Result<Snapshot> {
        self.request(Command::Shutdown).await
    }
}
impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

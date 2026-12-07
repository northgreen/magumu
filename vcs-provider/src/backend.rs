use futures_util::future::LocalBoxFuture;
use magumu_tools_provider::vcs::{Result, Status, Workspace};
use std::{path::PathBuf, rc::Rc};
use tokio_util::sync::CancellationToken;

/// 提供者本地的仓库发现实现，由服务适配层封装为 core 受管能力。
/// 后端持有仓库锁及进程实现；跨组件只发布服务对象。
pub trait Backend {
    /// 打开路径所属仓库，仓库外的有效目录返回空值。
    /// 同源仓库实例须共享锁，以串行化状态查询与写入。
    fn open(
        &self,
        path: PathBuf,
    ) -> LocalBoxFuture<'_, Result<Option<Rc<dyn RepositoryBackend>>>>;
}

/// 固定仓库的本地后端，拥有进程等待、持久账本与安全回收责任。
pub trait RepositoryBackend {
    /// 在独立取消域内读取当前状态快照。
    fn status(&self) -> LocalBoxFuture<'_, Result<Status>> {
        self.status_with_cancel(CancellationToken::new())
    }
    /// 读取可取消的状态快照；接受取消后须等待进程回收再返回。
    fn status_with_cancel(
        &self,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>>;
    /// 读取持久账本中的受管工作区快照。
    fn list(&self) -> LocalBoxFuture<'_, Result<Vec<Workspace>>>;
    /// 独占创建目标目录并绑定实例身份；失败或取消后完成安全收尾。
    fn create(
        &self,
        destination: PathBuf,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Workspace>>;
    /// 提交当前工作区并返回新快照；失败后由调用方重新查询实际状态。
    fn commit(
        &self,
        message: String,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<Status>>;
    /// 核验账本、目录及管理目录实例身份与干净状态后回收工作区。
    /// 回收一经准入，须完整等待安全清理结束。
    fn retire(
        &self,
        workspace: Workspace,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<()>>;
}

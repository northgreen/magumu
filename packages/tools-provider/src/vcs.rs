//! VCS合同；Git/Jujutsu进程实现由vcs-provider持有。
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ComponentValue, LocalFuture, PortableValue};
use composition_compat::{component_interface, path::PathValue};
use std::rc::Rc;

/// 只读仓库发现能力的接口键，由宿主注册到受管目录。
pub const DIRECTORY: &str = "vcs.directory/v1";
/// 仓库写入能力的独立接口键，宿主按写权限单独授予。
pub const WRITABLE_DIRECTORY: &str = "vcs.writable_directory/v1";

/// 仓库使用的版本控制后端类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.kind", version = 1)]
pub enum Kind {
    /// Git工作树。
    Git,
    /// Jujutsu工作区。
    Jujutsu,
}
/// VCS 领域失败；受管传输失败由外层 compat 结果保留。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.failure", version = 1)]
pub enum Failure {
    /// 路径无法解析为本机有效目录。
    InvalidPath,
    /// 目标目录缺少仓库标记。
    NotRepository,
    /// 新工作区的目标路径已有目录实例。
    DestinationExists,
    /// 工作区仍有变更或待保留内容，回收被拒绝。
    Dirty,
    /// 账本授权或目录、管理目录实例身份与回收目标失配。
    NotManaged,
    /// 已接受取消，并完成本次进程等待及安全收尾。
    Cancelled,
    /// 所需可执行程序缺失，携带程序名。
    MissingExecutable(String),
    /// 文件系统或取消观察失败的说明。
    Io(String),
    /// 子进程以失败状态结束，携带有界诊断。
    Process {
        /// 启动的版本控制程序名。
        program: String,
        /// 可取得的进程退出码；信号终止时可能为空。
        code: Option<i32>,
        /// 子进程标准错误文本。
        stderr: String,
    },
    /// 输出解析或提交消息校验失败。
    InvalidOutput,
    /// 安全清理尚待完成，携带需要检查的工作区路径。
    CleanupRequired(PathValue),
}
/// VCS 领域结果，与受管调用的传输结果分层。
pub type Result<T> = std::result::Result<T, Failure>;

/// 单次查询取得的仓库状态快照。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.status", version = 1)]
pub struct Status {
    /// 当前工作树或工作区的原生根路径。
    pub root: PathValue,
    /// 产生该快照的后端类型。
    pub kind: Kind,
    /// 当前提交身份；仓库尚无提交时可为空。
    pub commit: Option<String>,
    /// Jujutsu 当前 change 身份；Git 快照为空。
    pub change: Option<String>,
    /// 查询时是否存在工作区变更。
    pub dirty: bool,
}
/// 受管工作区的定位信息；回收时还须核对持久账本中的实例身份。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.workspace", version = 1)]
pub struct Workspace {
    /// 创建时分配的工作区名称。
    pub name: String,
    /// 保留平台编码的工作区目录路径。
    pub path: PathValue,
}

/// 实现回调仅保留在提供者，调用能力经core传递。
pub type Handler<I, O> = Rc<
    dyn Fn(
        CallContext,
        I,
    ) -> LocalFuture<composition_compat::Result<Result<O>>>,
>;

/// 由调用方提供的受管取消观察合同。
pub mod control {
    use super::*;
    /// 单次同步状态探针，适于跨ABI调用的独立排空。
    pub struct Probe(pub Rc<dyn Fn() -> composition_compat::Result<bool>>);
    #[component_interface(
        namespace = "vcs",
        name = "cancellation",
        version = 1,
        portable
    )]
    impl Probe {
        /// 同步读取调用方的取消状态，观察失败沿传输结果返回。
        pub fn is_cancelled(&self) -> composition_compat::Result<bool> {
            (self.0)()
        }
    }
}

/// 只读仓库入口；实现及仓库锁由提供者持有，服务引用经 core 传递。
pub struct Directory {
    /// 探测路径所属仓库并读取一次状态快照。
    pub probe: Handler<PathValue, Option<Status>>,
    /// 经调用上下文在提供者代码 owner 下发布只读仓库服务引用。
    pub open: Handler<PathValue, Option<ServiceRef<Repository>>>,
}
#[component_interface(
    namespace = "vcs",
    name = "directory",
    version = 1,
    portable
)]
impl Directory {
    /// 返回路径所属仓库的状态快照；有效目录位于仓库外时返回空值。
    pub async fn probe(
        &self,
        ctx: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<Result<Option<Status>>> {
        (self.probe)(ctx, path).await
    }
    /// 发布只读仓库能力，服务绑定提供者代码 owner 的代次。
    /// `ctx` 保留本次调用方身份，派生服务沿提供者 owner 管理生命周期。
    pub async fn open(
        &self,
        ctx: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<Result<Option<ServiceRef<Repository>>>>
    {
        (self.open)(ctx, path).await
    }
}
/// 固定仓库的只读能力，查询由提供者与写入共享仓库锁。
pub struct Repository {
    /// 读取单次状态快照的回调。
    pub status: Handler<(), Status>,
    /// 观察调用方取消能力的状态查询回调。
    pub status_cancellable: Handler<ServiceRef<control::Probe>, Status>,
    /// 读取提供者持久账本中受管工作区的回调。
    pub list: Handler<(), Vec<Workspace>>,
}
#[component_interface(
    namespace = "vcs",
    name = "repository",
    version = 1,
    portable
)]
impl Repository {
    /// 读取当前状态快照；本入口使用提供者的独立取消域。
    pub async fn status(
        &self,
        ctx: CallContext,
    ) -> composition_compat::Result<Result<Status>> {
        (self.status)(ctx, ()).await
    }
    /// 通过调用方探针观察取消；提供者在取消后等待查询进程完成回收。
    pub async fn status_cancellable(
        &self,
        ctx: CallContext,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Status>> {
        (self.status_cancellable)(ctx, control).await
    }
    /// 返回受管工作区账本快照，供宿主选择后续回收目标。
    pub async fn list(
        &self,
        ctx: CallContext,
    ) -> composition_compat::Result<Result<Vec<Workspace>>> {
        (self.list)(ctx, ()).await
    }
}
/// 宿主单独授权的写入入口，使用与只读目录同源的提供者。
pub struct WritableDirectory(
    /// 在提供者代码 owner 下发布仓库写入服务的回调。
    pub Handler<PathValue, Option<ServiceRef<WritableRepository>>>,
);
#[component_interface(
    namespace = "vcs",
    name = "writable_directory",
    version = 1,
    portable
)]
impl WritableDirectory {
    /// 发布路径所属仓库的写入能力；有效目录位于仓库外时返回空值。
    pub async fn open(
        &self,
        ctx: CallContext,
        path: PathValue,
    ) -> composition_compat::Result<
        Result<Option<ServiceRef<WritableRepository>>>,
    > {
        (self.0)(ctx, path).await
    }
}
/// 固定仓库的受管写入能力；调用方传入取消探针，提供者负责副作用收尾。
pub struct WritableRepository {
    /// 创建工作区并记录回收身份的回调。
    pub create: Handler<(PathValue, ServiceRef<control::Probe>), Workspace>,
    /// 提交当前工作区并返回状态快照的回调。
    pub commit: Handler<(String, ServiceRef<control::Probe>), Status>,
    /// 校验账本与实例身份后回收工作区的回调。
    pub retire: Handler<(Workspace, ServiceRef<control::Probe>), ()>,
}
#[component_interface(
    namespace = "vcs",
    name = "writable_repository",
    version = 1,
    portable
)]
impl WritableRepository {
    /// 在独占目标目录创建工作区；取消后先等待进程，再进行安全清理。
    pub async fn create(
        &self,
        ctx: CallContext,
        destination: PathValue,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Workspace>> {
        (self.create)(ctx, (destination, control)).await
    }
    /// 以给定消息提交当前工作区并返回新快照；失败后调用方应重新查询现状。
    pub async fn commit(
        &self,
        ctx: CallContext,
        message: String,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<Status>> {
        (self.commit)(ctx, (message, control)).await
    }
    /// 核对账本、目录实例与干净状态后回收；回收准入后等待完整清理结束。
    pub async fn retire(
        &self,
        ctx: CallContext,
        workspace: Workspace,
        control: ServiceRef<control::Probe>,
    ) -> composition_compat::Result<Result<()>> {
        (self.retire)(ctx, (workspace, control)).await
    }
}

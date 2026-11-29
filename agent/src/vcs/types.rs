//! VCS 的拥有型跨语言数据；路径通过既有 PathValue 无损传递。
use crate::protocol::PathValue;
use composition_compat::{ComponentValue, PortableValue};

/// 仓库所采用的版本控制系统；共置仓库使用 Jujutsu。
#[derive(Clone, Copy, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.kind", version = 1)]
pub enum Kind {
    /// Git 工作树。
    Git,
    /// Jujutsu 工作区，可与 Git 共置。
    Jujutsu,
}

/// 操作失败的稳定分类；过程错误禁止解释成无仓库。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.failure", version = 1)]
pub enum Failure {
    /// 路径缺失、含非法字符或超出句柄范围。
    InvalidPath,
    /// 指定目录没有仓库。
    NotRepository,
    /// 目标已存在，保留其中所有文件。
    DestinationExists,
    /// 工作区含未提交或忽略的用户文件，拒绝回收。
    Dirty,
    /// 目标属于其他仓库或是主工作区。
    NotManaged,
    /// 取消已观察，子进程已回收。
    Cancelled,
    /// 可执行文件缺失。
    MissingExecutable(String),
    /// 系统读写错误。
    Io(String),
    /// 子进程失败；输出有界且作为数据传递。
    Process {
        /// argv 的程序名。
        program: String,
        /// 可取得的退出码。
        code: Option<i32>,
        /// 有界标准错误。
        stderr: String,
    },
    /// 机器输出违反预期协议。
    InvalidOutput,
    /// 部分创建留下的目录需人工检查，禁止盲目删除。
    CleanupRequired(PathValue),
}

/// 保留 VCS 分类的业务结果。
pub type Result<T> = std::result::Result<T, Failure>;

/// 固定于所打开仓库的身份和当前工作树状态。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.status", version = 1)]
pub struct Status {
    /// 规范化的仓库工作树根。
    pub root: PathValue,
    /// JJ 优先的实际提供者。
    pub kind: Kind,
    /// 完整 commit ID；Git 空库为 None。
    pub commit: Option<String>,
    /// JJ 稳定 change ID；Git 为 None。
    pub change: Option<String>,
    /// 目录与当前提交存在差异或含未跟踪文件。
    pub dirty: bool,
}

/// 已登记隔离工作区，不包含任意进程参数。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "vcs.workspace", version = 1)]
pub struct Workspace {
    /// 提供者登记的稳定工作区名称。
    pub name: String,
    /// 规范化工作区路径。
    pub path: PathValue,
}

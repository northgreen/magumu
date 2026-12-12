//! 保留实例与快照的结构化错误；缺失依赖和循环通常作为Blocker观察
use crate::{FiberId, Snapshot};
use std::fmt;

/// 内核操作结果；失败不代表已接受的异步清理已经停止
pub type Result<T> = std::result::Result<T, Error>;

/// 生命周期或受管操作错误；清理故障保留原依赖与剩余回执
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// 发现批次准备后，注册或退役已改变发现修订
    RevisionConflict {
        /// 调用者准备时冻结的修订
        expected: u64,
        /// 提交时观察的实际修订
        actual: u64,
    },
    /// 批次的提供者代次、完整导出集合或附属参与者校验失败
    InvalidDiscoveryBatch,
    /// 调用访问了未声明依赖的服务
    UndeclaredAccess(&'static str),
    /// 依赖当前不可用于该调用
    InactiveAccess(&'static str),
    /// 本代次已提交的可选依赖没有提供者；后续出现需等待重新激活
    OptionalDependencyMissing(&'static str),
    /// 上下文或租约签发者的激活代次已失效
    StaleActivation,
    /// 获取开始前目标依赖已经变化
    TargetChanged,
    /// 激活尝试填充未声明的输出槽
    UndeclaredProvision(&'static str),
    /// 同一域中的服务预留或提供者发生冲突
    ProviderConflict(&'static str),
    /// 服务、元数据或输出无法还原为调用声明的类型
    TypeMismatch(&'static str),
    /// 指定实例不在当前注册表中
    UnknownFiber(FiberId),
    /// 父身份、激活代次或父子归属不符合操作约束
    InvalidParent,
    /// 实例尚未退役排空，或仍有子实例，不能移除
    NotRemovable(FiberId),
    /// 激活工厂或步骤返回业务错误
    ActivationFailed(String),
    /// 逆操作返回错误；实例保留为Faulted
    CleanupFailed(String),
    /// 受管工厂、操作或逆操作发生panic
    TaskPanicked(String),
    /// 附属状态导入panic，可能已有部分副作用；保留故障实例及回执供诊断
    PublicationFault(String),
    /// 协调器命令通道已关闭
    RuntimeClosed,
    /// 观察超时；快照用于解释阻塞，已接受工作仍在运行
    TransitionStalled(Snapshot),
    /// 存在无法安全释放的清理或发布故障，附带保留资源的快照
    Faulted(Snapshot),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

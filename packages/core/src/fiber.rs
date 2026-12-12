//! 协调器独占的实例状态，以及不暴露服务值的生命周期快照
//!
//! target是下一目标，committed在卸载期间仍钉住原依赖；回执数不是调用数
use crate::{
    BindingId, Error, FiberId, View,
    coeffect::{Slot, Value},
    effect::Receipt,
    key::ErasedKey,
    module::Component,
};
use std::collections::BTreeMap;

/// 单个实例的激活和清理状态；退役标记独立且单调
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiberState {
    /// 无已安装代次，等待依赖或保持退役
    Inactive,
    /// 固定依赖后逐步获取资源，尚未对外发现
    Loading,
    /// 激活完成，未退役时可被发现
    Active,
    /// 停止发现，等待调用和使用者排空后逆序释放
    Unloading,
    /// 激活失败且已回滚已知资源，等待显式修订
    Failed,
    /// 清理或附属发布导入失败，保留依赖和剩余回执供诊断
    Faulted,
}
/// 解释尚未激活或无法排空的原因，不据此推断工作已经取消
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocker {
    /// 缺失的服务诊断标签
    MissingDependencies(Vec<&'static str>),
    /// 检测到的依赖环实例
    DependencyCycle(Vec<FiberId>),
    /// 卸载前仍须等待的已提交使用者
    WaitingFor(Vec<FiberId>),
    /// 仍在执行的激活步骤、调用或逆操作
    InFlight {
        /// 在途操作的诊断标签
        effect: String,
    },
}
/// 一个协调器观察点上的实例信息；身份和代次必须一起解释
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// 有效依赖声明，包含继承依赖
    pub required: Vec<crate::ServiceKey>,
    /// 有效可选依赖声明，包含继承依赖；缺失仍允许激活
    pub optional: Vec<crate::ServiceKey>,
    /// 该实例声明的完整服务导出集合
    pub provided: Vec<crate::ServiceKey>,
    /// 已提交服务键与真实提供者代次
    pub dependencies: Vec<(crate::ServiceKey, BindingId)>,
    /// 注册身份
    pub id: FiberId,
    /// 组件的诊断名称
    pub name: String,
    /// 当前生命周期状态
    pub state: FiberState,
    /// 最近一次开始激活的代次
    pub epoch: u64,
    /// 是否已单调请求退役
    pub retired: bool,
    /// 所有权父节点，与服务依赖图不同
    pub parent: Option<FiberId>,
    /// 已提交依赖的诊断标签投影
    pub committed: Vec<(&'static str, BindingId)>,
    /// 尚未释放的已登记资源回执数，不是在途调用数
    pub pending_effects: usize,
    /// 失败逆操作的标签；该FnOnce回执不会自动重试
    pub failed_effect: Option<String>,
    /// 最近的受管工作或清理错误
    pub error: Option<Box<Error>>,
    /// 当前无法推进的具体原因
    pub blockers: Vec<Blocker>,
}
/// 单次命令读取的全注册表快照，不携带服务访问能力
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// 仍在注册表中的实例，包含已退役及故障实例
    pub fibers: Vec<Status>,
}
impl Snapshot {
    /// 按注册身份借用实例状态；已移除时返回None
    pub fn get(&self, id: FiberId) -> Option<&Status> {
        self.fibers.iter().find(|f| f.id == id)
    }
    /// 是否没有Loading、Unloading或Faulted；不表示所有依赖都能满足
    pub fn is_quiet(&self) -> bool {
        self.fibers.iter().all(|f| {
            matches!(
                f.state,
                FiberState::Inactive | FiberState::Active | FiberState::Failed
            )
        })
    }
}

#[derive(Clone)]
pub(crate) struct Binding {
    pub id: BindingId,
    pub value: Value,
}
pub(crate) type Committed = BTreeMap<ErasedKey, Option<Binding>>;
pub(crate) type Target = Option<BTreeMap<ErasedKey, Option<BindingId>>>;

pub(crate) struct Fiber {
    /// 组件定义与工厂；每次激活从这里创建实例。
    pub component: Component,
    /// 创建该实例的所有权父节点；根实例为空。
    pub parent: Option<FiberId>,
    /// 父实例登记本实例时产生的回执序号，用于回收归属。
    pub parent_receipt: Option<u64>,
    /// 实例在未激活状态被退役时允许直接移除。
    pub discard_when_inactive: bool,
    /// 解析依赖和提供者时使用的视图。
    pub view: View,
    /// 当前生命周期状态。
    pub state: FiberState,
    /// 最近一次开始激活的代次。
    pub epoch: u64,
    /// 是否已单调请求退役。
    pub retired: bool,
    /// 下一目标依赖；None 表示尚未解析。
    pub target: Target,
    /// 已提交并对外发现的服务绑定。
    pub committed: Committed,
    /// 本次激活按服务槽保存的值。
    pub bindings: BTreeMap<Slot, Value>,
    /// 按获取顺序记录、待逆序执行的清理回执。
    pub receipts: Vec<Receipt>,
    /// 是否存在在途激活步骤、调用或逆操作。
    pub busy: bool,
    /// 在途调用计数，用于排空判定。
    pub calls: usize,
    /// 在途操作的诊断标签。
    pub operations: Vec<String>,
    /// 激活步骤已返回 Done，等待在途调用排空。
    pub finished: bool,
    /// 当前执行步骤的诊断标签。
    pub current: Option<String>,
    /// 失败逆操作的标签；该回执不会自动重试。
    pub failed_effect: Option<String>,
    /// 保留的失败原因，用于 Snapshot 与重试判断。
    pub error: Option<Error>,
}
impl Fiber {
    pub fn new(
        component: Component,
        parent: Option<FiberId>,
        view: View,
    ) -> Self {
        Self {
            component,
            parent,
            parent_receipt: None,
            discard_when_inactive: false,
            view,
            state: FiberState::Inactive,
            epoch: 0,
            retired: false,
            target: None,
            committed: BTreeMap::new(),
            bindings: BTreeMap::new(),
            receipts: Vec::new(),
            busy: false,
            calls: 0,
            operations: Vec::new(),
            finished: false,
            current: None,
            failed_effect: None,
            error: None,
        }
    }
    pub fn identity(&self, id: FiberId) -> BindingId {
        BindingId {
            fiber: id,
            epoch: self.epoch,
        }
    }
    pub fn installed(&self) -> bool {
        matches!(
            self.state,
            FiberState::Loading
                | FiberState::Active
                | FiberState::Unloading
                | FiberState::Faulted
        )
    }
    /// 比较绑定身份不需要构造临时映射，仍区分None与空依赖集合。
    pub fn target_matches_committed(&self) -> bool {
        self.target.as_ref().is_some_and(|target| {
            target.len() == self.committed.len()
                && target.iter().map(|(key, binding)| (key, *binding)).eq(self
                    .committed
                    .iter()
                    .map(|(key, binding)| {
                        (key, binding.as_ref().map(|binding| binding.id))
                    }))
        })
    }
}

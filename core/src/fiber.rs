use crate::{
    BindingId, Error, FiberId, View,
    coeffect::{Slot, Value},
    effect::Receipt,
    key::ErasedKey,
    module::Component,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiberState {
    Inactive,
    Loading,
    Active,
    Unloading,
    Failed,
    Faulted,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocker {
    MissingDependencies(Vec<&'static str>),
    DependencyCycle(Vec<FiberId>),
    WaitingFor(Vec<FiberId>),
    InFlight { effect: String },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub required: Vec<crate::ServiceKey>,
    pub provided: Vec<crate::ServiceKey>,
    pub dependencies: Vec<(crate::ServiceKey, BindingId)>,
    pub id: FiberId,
    pub name: String,
    pub state: FiberState,
    pub epoch: u64,
    pub retired: bool,
    pub parent: Option<FiberId>,
    pub committed: Vec<(&'static str, BindingId)>,
    pub pending_effects: usize,
    pub failed_effect: Option<String>,
    pub error: Option<Box<Error>>,
    pub blockers: Vec<Blocker>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub fibers: Vec<Status>,
}
impl Snapshot {
    pub fn get(&self, id: FiberId) -> Option<&Status> {
        self.fibers.iter().find(|f| f.id == id)
    }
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
pub(crate) type Committed = BTreeMap<ErasedKey, Binding>;
pub(crate) type Target = Option<BTreeMap<ErasedKey, BindingId>>;

pub(crate) struct Fiber {
    pub component: Component,
    pub parent: Option<FiberId>,
    pub parent_receipt: Option<u64>,
    pub discard_when_inactive: bool,
    pub view: View,
    pub state: FiberState,
    pub epoch: u64,
    pub retired: bool,
    pub target: Target,
    pub committed: Committed,
    pub bindings: BTreeMap<Slot, Value>,
    pub receipts: Vec<Receipt>,
    pub busy: bool,
    pub calls: usize,
    pub operations: Vec<String>,
    pub finished: bool,
    pub current: Option<String>,
    pub failed_effect: Option<String>,
    pub error: Option<Error>,
}
impl Fiber {
    pub fn new(component: Component, parent: Option<FiberId>, view: View) -> Self {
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
            FiberState::Loading | FiberState::Active | FiberState::Unloading | FiberState::Faulted
        )
    }
    /// 比较绑定身份不需要构造临时映射，仍区分None与空依赖集合。
    pub fn target_matches_committed(&self) -> bool {
        self.target.as_ref().is_some_and(|target| {
            target.len() == self.committed.len()
                && target.iter().eq(self
                    .committed
                    .iter()
                    .map(|(key, binding)| (key, &binding.id)))
        })
    }
}

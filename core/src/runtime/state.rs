//! 目标解析、已提交依赖访问及快照投影；所有数据仅由Driver写入
//!
//! 预留决定服务唯一性，Active绑定决定可用性；清理查已提交绑定，重新发现只用于目标解析
use crate::{
    BindingId, Blocker, Error, FiberId, FiberState, Result, Snapshot, Status,
    coeffect::{Policy, Slot, Value},
    fiber::{Binding, Committed, Fiber, Target},
    key::ErasedKey,
};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;

#[derive(Default)]
pub(crate) struct State {
    /// 服务图发现修订号；导出集合变化时递增。
    pub revision: u64,
    /// 按 FiberId 保存的实例状态。
    pub fibers: BTreeMap<FiberId, Fiber>,
    /// 服务槽到唯一提供者实例的预留。
    pub reservations: BTreeMap<Slot, FiberId>,
    /// 根关闭已开始，新工作被拒绝。
    pub closing: bool,
}
impl State {
    /// 纯调用Scope不改变服务图；退役含服务后代的Scope仍推进发现revision
    pub fn contains_exports(&self, root: FiberId) -> bool {
        self.fibers.iter().any(|(id, fiber)| {
            if fiber.component.spec.provide.is_empty() {
                return false;
            }
            let mut current = Some(*id);
            while let Some(id) = current {
                if id == root {
                    return true;
                }
                current = self.fibers.get(&id).and_then(|fiber| fiber.parent);
            }
            false
        })
    }
    pub fn fiber(&self, who: BindingId) -> Result<&Fiber> {
        let fiber =
            self.fibers.get(&who.fiber).ok_or(Error::StaleActivation)?;
        if fiber.epoch != who.epoch {
            return Err(Error::StaleActivation);
        }
        Ok(fiber)
    }
    /// 清理允许使用原Unloading代次；普通调用须同时满足当前目标与退役检查
    pub fn check(&self, who: BindingId, cleanup: bool) -> Result<()> {
        let f = self.fiber(who)?;
        if cleanup && f.state == FiberState::Unloading {
            return Ok(());
        }
        if !matches!(f.state, FiberState::Loading | FiberState::Active) {
            return Err(Error::StaleActivation);
        }
        if f.retired || !f.target_matches_committed() {
            return Err(Error::TargetChanged);
        }
        Ok(())
    }
    pub fn resolve(&self, id: FiberId) -> Option<Committed> {
        let f = &self.fibers[&id];
        if f.retired || f.error.is_some() || self.optional_cycle(id) {
            return None;
        }
        f.component
            .spec
            .inject
            .keys()
            .map(|key| {
                let binding = self.resolve_binding(f, *key);
                if binding.is_none() && !f.component.spec.optional.contains(key)
                {
                    return None;
                }
                Some((*key, binding))
            })
            .collect()
    }
    pub fn target(&self, id: FiberId) -> Target {
        let fiber = &self.fibers[&id];
        if fiber.retired || fiber.error.is_some() || self.optional_cycle(id) {
            return None;
        }
        fiber
            .component
            .spec
            .inject
            .keys()
            .map(|key| {
                let identity =
                    self.resolve_source(fiber, *key).map(|(id, _)| id);
                if identity.is_none()
                    && !fiber.component.spec.optional.contains(key)
                {
                    return None;
                }
                Some((*key, identity))
            })
            .collect()
    }
    fn resolve_source(
        &self,
        fiber: &Fiber,
        key: ErasedKey,
    ) -> Option<(BindingId, &Value)> {
        let provider =
            *self.reservations.get(&Slot(key, fiber.view.realm(key)))?;
        let source = &self.fibers[&provider];
        if source.retired || source.state != FiberState::Active {
            return None;
        }
        Some((
            source.identity(provider),
            source.bindings.get(&Slot(key, source.view.realm(key)))?,
        ))
    }
    fn resolve_binding(
        &self,
        fiber: &Fiber,
        key: ErasedKey,
    ) -> Option<Binding> {
        let (id, value) = self.resolve_source(fiber, key)?;
        Some(Binding {
            id,
            value: value.clone(),
        })
    }
    /// 实时扫描原服务槽及Active身份；未变化时保留原目标，避免每次驱动分配两张表。
    pub fn target_is_current(&self, id: FiberId) -> bool {
        let fiber = &self.fibers[&id];
        if fiber.retired || fiber.error.is_some() || self.optional_cycle(id) {
            return fiber.target.is_none();
        }
        let mut resolved = 0;
        for key in fiber.component.spec.inject.keys() {
            let source = self.resolve_source(fiber, *key).map(|(id, _)| id);
            if source.is_none() && !fiber.component.spec.optional.contains(key)
            {
                return fiber.target.is_none();
            }
            if fiber.target.as_ref().and_then(|target| target.get(key))
                == Some(&source)
            {
                resolved += 1;
            }
        }
        fiber.target.as_ref().is_some_and(|target| {
            target.len() == fiber.component.spec.inject.len()
                && resolved == target.len()
        })
    }
    /// Faulted仍算已安装使用者，不能因其无在途工作就提前释放提供者
    pub fn relied(&self, id: FiberId) -> Vec<FiberId> {
        self.fibers
            .iter()
            .filter_map(|(other, f)| {
                (*other != id
                    && f.installed()
                    && f.committed.values().flatten().any(|b| b.id.fiber == id))
                .then_some(*other)
            })
            .collect()
    }
    pub fn lookup(
        &self,
        who: BindingId,
        key: ErasedKey,
    ) -> Result<(Value, Option<Policy>)> {
        let policy = self.access_policy(who, key)?;
        let mut id = who.fiber;
        loop {
            let f = &self.fibers[&id];
            if f.component.spec.inject.contains_key(&key) {
                let binding = f
                    .committed
                    .get(&key)
                    .ok_or(Error::InactiveAccess(key.name))?
                    .as_ref()
                    .ok_or(Error::OptionalDependencyMissing(key.name))?;
                return Ok((binding.value.clone(), policy));
            }
            if f.component.spec.provide.contains(&key) {
                let value = f
                    .bindings
                    .get(&Slot(key, f.view.realm(key)))
                    .cloned()
                    .ok_or(Error::InactiveAccess(key.name))?;
                return Ok((value, policy));
            }
            id = f.parent.ok_or(Error::UndeclaredAccess(key.name))?;
        }
    }
    fn access_policy(
        &self,
        who: BindingId,
        key: ErasedKey,
    ) -> Result<Option<Policy>> {
        let outer = self.fiber(who)?.view.policy(key)?;
        let mut id = who.fiber;
        loop {
            let fiber = &self.fibers[&id];
            if let Some(metadata) = fiber.component.spec.inject.get(&key) {
                return match (metadata.clone(), outer) {
                    (Some(a), Some(b)) => a.combine(&b).map(Some),
                    (a, b) => Ok(a.or(b)),
                };
            }
            if fiber.component.spec.provide.contains(&key) {
                return Ok(outer);
            }
            id = fiber.parent.ok_or(Error::UndeclaredAccess(key.name))?;
        }
    }
    pub fn optional_service_owner(
        &self,
        who: BindingId,
        key: ErasedKey,
    ) -> Result<Option<BindingId>> {
        self.access_policy(who, key)?;
        match self.service_owner(who, key) {
            Ok(owner) => Ok(Some(owner)),
            Err(Error::OptionalDependencyMissing(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
    pub fn service_owner(
        &self,
        who: BindingId,
        key: ErasedKey,
    ) -> Result<BindingId> {
        self.fiber(who)?;
        let mut id = who.fiber;
        loop {
            let f = &self.fibers[&id];
            if f.component.spec.inject.contains_key(&key) {
                return f
                    .committed
                    .get(&key)
                    .ok_or(Error::InactiveAccess(key.name))?
                    .as_ref()
                    .map(|b| b.id)
                    .ok_or(Error::OptionalDependencyMissing(key.name));
            }
            if f.component.spec.provide.contains(&key) {
                if !f.bindings.contains_key(&Slot(key, f.view.realm(key))) {
                    return Err(Error::InactiveAccess(key.name));
                }
                return Ok(f.identity(id));
            }
            id = f.parent.ok_or(Error::UndeclaredAccess(key.name))?;
        }
    }
    pub fn edges(&self, id: FiberId) -> Vec<FiberId> {
        let f = &self.fibers[&id];
        f.component
            .spec
            .inject
            .keys()
            .filter_map(|key| {
                self.reservations
                    .get(&Slot(*key, f.view.realm(*key)))
                    .copied()
                    .filter(|provider| !self.fibers[provider].retired)
            })
            .collect()
    }
    fn reachable(&self, from: FiberId) -> BTreeSet<FiberId> {
        let mut seen = BTreeSet::new();
        let mut work = self.edges(from);
        while let Some(id) = work.pop() {
            if seen.insert(id) {
                work.extend(self.edges(id));
            }
        }
        seen
    }
    fn optional_cycle(&self, id: FiberId) -> bool {
        !self.fibers[&id].component.spec.optional.is_empty()
            && !self.cycle(id).is_empty()
    }
    /// 相互可达节点恰为此实例所在强连通分量，仅用于阻塞诊断
    pub fn cycle(&self, id: FiberId) -> Vec<FiberId> {
        let reachable = self.reachable(id);
        if !reachable.contains(&id) {
            return Vec::new();
        }
        reachable
            .into_iter()
            .filter(|other| self.reachable(*other).contains(&id))
            .collect()
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            fibers: self
                .fibers
                .iter()
                .map(|(id, f)| self.status(*id, f))
                .collect(),
        }
    }
    fn status(&self, id: FiberId, f: &Fiber) -> Status {
        let mut blockers = Vec::new();
        blockers.extend(f.operations.iter().map(|label| Blocker::InFlight {
            effect: label.clone(),
        }));
        if let Some(effect) = &f.current {
            blockers.push(Blocker::InFlight {
                effect: effect.clone(),
            });
        }
        if f.state == FiberState::Unloading {
            let relied = self.relied(id);
            if !relied.is_empty() {
                blockers.push(Blocker::WaitingFor(relied));
            }
        }
        if f.state == FiberState::Inactive && !f.retired {
            let cycle = self.cycle(id);
            if !cycle.is_empty() {
                blockers.push(Blocker::DependencyCycle(cycle));
            }
            let missing = f
                .component
                .spec
                .inject
                .keys()
                .filter(|key| !f.component.spec.optional.contains(key))
                .filter(|key| {
                    let slot = Slot(**key, f.view.realm(**key));
                    self.reservations
                        .get(&slot)
                        .and_then(|p| self.fibers.get(p))
                        .is_none_or(|p| {
                            p.state != FiberState::Active
                                || !p.bindings.contains_key(&Slot(
                                    **key,
                                    p.view.realm(**key),
                                ))
                        })
                })
                .map(|key| key.name)
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                blockers.push(Blocker::MissingDependencies(missing));
            }
        }
        Status {
            required: f
                .component
                .spec
                .inject
                .keys()
                .filter(|key| !f.component.spec.optional.contains(key))
                .map(|key| crate::ServiceKey(*key))
                .collect(),
            optional: f
                .component
                .spec
                .optional
                .iter()
                .map(|key| crate::ServiceKey(*key))
                .collect(),
            provided: f
                .component
                .spec
                .provide
                .iter()
                .map(|key| crate::ServiceKey(*key))
                .collect(),
            dependencies: f
                .committed
                .iter()
                .filter_map(|(key, binding)| {
                    binding
                        .as_ref()
                        .map(|binding| (crate::ServiceKey(*key), binding.id))
                })
                .collect(),
            id,
            name: f.component.name.clone(),
            state: f.state,
            epoch: f.epoch,
            retired: f.retired,
            parent: f.parent,
            committed: f
                .committed
                .iter()
                .filter_map(|(k, b)| b.as_ref().map(|b| (k.name, b.id)))
                .collect(),
            pending_effects: f.receipts.len(),
            failed_effect: f.failed_effect.clone(),
            error: f.error.clone().map(Box::new),
            blockers,
        }
    }
    pub fn quiet(&self) -> bool {
        self.fibers.values().all(|f| {
            !f.busy
                && f.calls == 0
                && matches!(
                    f.state,
                    FiberState::Inactive
                        | FiberState::Active
                        | FiberState::Failed
                        | FiberState::Faulted
                )
        })
    }
}

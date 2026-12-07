//! 发现批次的唯一写者；校验阶段无用户future，整批失败不触碰旧绑定
use super::{DiscoveryChange, DiscoveryCommit, driver::Driver};
use crate::{BindingId, Error, FiberId, FiberState, Result, coeffect::Slot};
use std::collections::BTreeSet;

impl Driver {
    pub(super) fn cutover(
        &mut self,
        revision: u64,
        changes: Vec<DiscoveryChange>,
    ) -> Result<DiscoveryCommit> {
        if revision != self.state.revision {
            return Err(Error::RevisionConflict {
                expected: revision,
                actual: self.state.revision,
            });
        }
        if self.state.closing || changes.is_empty() {
            return Err(Error::InvalidDiscoveryBatch);
        }
        let mut slots = BTreeSet::new();
        let mut displaced = BTreeSet::new();
        for change in &changes {
            let slot = Slot(change.key.0, change.view.realm(change.key.0));
            if !slots.insert(slot) {
                return Err(Error::InvalidDiscoveryBatch);
            }
            let actual = self.discovered(slot);
            if actual != change.expected {
                return Err(Error::TargetChanged);
            }
            let candidate = self.state.fiber(change.candidate)?;
            if candidate.state != FiberState::Active
                || candidate.retired
                || !candidate.target_matches_committed()
                || !candidate.bindings.contains_key(&Slot(
                    change.key.0,
                    candidate.view.realm(change.key.0),
                ))
            {
                return Err(Error::StaleActivation);
            }
            if let Some(previous) = self.state.reservations.get(&slot)
                && *previous != change.candidate.fiber
            {
                displaced.insert(*previous);
            }
        }
        self.validate_displaced(&changes, &displaced)?;
        for change in &changes {
            let candidate = self.state.fiber(change.candidate)?;
            if candidate
                .committed
                .values()
                .flatten()
                .any(|binding| displaced.contains(&binding.id.fiber))
            {
                return Err(Error::TargetChanged);
            }
        }
        let mut publications = Vec::<crate::Publication>::new();
        for publication in changes.iter().filter_map(|change| {
            self.state.fibers[&change.candidate.fiber]
                .view
                .publication()
        }) {
            if !publications
                .iter()
                .any(|previous| previous.same_batch(&publication))
            {
                publications.push(publication);
            }
        }
        let mut resources = BTreeSet::new();
        for publication in &publications {
            for owner in publication.required_owners() {
                if displaced.contains(&owner.fiber) {
                    return Err(Error::StaleActivation);
                }
                let owner = self.state.fiber(owner)?;
                if owner.state != FiberState::Active
                    || owner.retired
                    || !owner.target_matches_committed()
                {
                    return Err(Error::StaleActivation);
                }
                if owner
                    .committed
                    .values()
                    .flatten()
                    .any(|binding| displaced.contains(&binding.id.fiber))
                {
                    return Err(Error::TargetChanged);
                }
            }
            publication.local_validate(&mut resources)?;
        }
        // 从这里开始没有失败点，也不执行任何工厂、方法或清理future
        for change in changes {
            self.state.reservations.insert(
                Slot(change.key.0, change.view.realm(change.key.0)),
                change.candidate.fiber,
            );
        }
        for old in &displaced {
            self.state
                .fibers
                .get_mut(old)
                .expect("validated provider")
                .retired = true;
        }
        self.state.revision += 1;
        for publication in publications {
            publication.publish();
        }
        Ok(DiscoveryCommit {
            revision: self.state.revision,
            displaced: displaced.into_iter().collect(),
        })
    }

    pub(super) fn discovered(&self, slot: Slot) -> Option<BindingId> {
        let id = self.state.reservations.get(&slot)?;
        let source = self.state.fibers.get(id)?;
        (!source.retired
            && source.state == FiberState::Active
            && source
                .bindings
                .contains_key(&Slot(slot.0, source.view.realm(slot.0))))
        .then(|| source.identity(*id))
    }

    /// 一个owner的多接口不能只切走一半后将另一半随owner退役
    fn validate_displaced(
        &self,
        changes: &[DiscoveryChange],
        displaced: &BTreeSet<FiberId>,
    ) -> Result<()> {
        for id in displaced {
            let fiber = &self.state.fibers[id];
            for key in &fiber.component.spec.provide {
                if !changes.iter().any(|change| {
                    change.key.0 == *key
                        && change
                            .expected
                            .is_some_and(|expected| expected.fiber == *id)
                }) {
                    return Err(Error::InvalidDiscoveryBatch);
                }
            }
        }
        Ok(())
    }
}

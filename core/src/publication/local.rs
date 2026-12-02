//! !Send状态只留在注册线程；Send的View只携带发布身份和线程约束
use super::*;
use std::{cell::RefCell, collections::BTreeMap};

type Check = Box<dyn Fn() -> crate::Result<()>>;
type Apply = Box<dyn FnOnce()>;
struct Participant {
    state: std::sync::Weak<State>,
    resource: PublicationResource,
    check: Check,
    apply: Apply,
}
thread_local! {
    static LOCAL: RefCell<BTreeMap<usize, Vec<Participant>>> =
        const { RefCell::new(BTreeMap::new()) };
}
impl Drop for State {
    fn drop(&mut self) {
        // 通常由LocalSet上的退役释放；跨线程最后释放则由下一次注册清扫Weak。
        let key = self as *const Self as usize;
        let _ = LOCAL.try_with(|local| {
            if let Ok(mut local) = local.try_borrow_mut() {
                local.remove(&key);
            }
        });
    }
}
impl Publication {
    fn local_key(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    pub(super) fn local_stage(
        &self,
        resource: PublicationResource,
        check: Check,
        apply: Apply,
    ) -> crate::Result<()> {
        let thread = std::thread::current().id();
        let mut registered = self.0.local.lock().expect("发布线程锁");
        if self.is_visible() || registered.is_some_and(|owner| owner != thread)
        {
            return Err(crate::Error::InvalidDiscoveryBatch);
        }
        *registered = Some(thread);
        LOCAL.with_borrow_mut(|local| {
            // 失败候选不保持任何状态强引用；下一次注册回收失效参与者。
            local.retain(|_, participants| {
                participants.retain(|entry| entry.state.strong_count() > 0);
                !participants.is_empty()
            });
            local
                .entry(self.local_key())
                .or_default()
                .push(Participant {
                    state: Arc::downgrade(&self.0),
                    resource,
                    check,
                    apply,
                });
        });
        Ok(())
    }
    pub(crate) fn local_validate(
        &self,
        resources: &mut std::collections::BTreeSet<usize>,
    ) -> crate::Result<()> {
        if self
            .0
            .local
            .lock()
            .expect("发布线程锁")
            .is_some_and(|owner| owner != std::thread::current().id())
        {
            return Err(crate::Error::InvalidDiscoveryBatch);
        }
        LOCAL.with_borrow(|local| {
            for participant in
                local.get(&self.local_key()).into_iter().flatten()
            {
                if !resources
                    .insert(Arc::as_ptr(&participant.resource.0) as usize)
                {
                    return Err(crate::Error::InvalidDiscoveryBatch);
                }
                (participant.check)()?;
            }
            Ok(())
        })
    }
    pub(super) fn local_apply(&self) {
        let entries =
            LOCAL.with_borrow_mut(|local| local.remove(&self.local_key()));
        for entry in entries.into_iter().flatten() {
            (entry.apply)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_resource_and_foreign_thread_are_rejected_without_apply() {
        let first = Publication::staged(vec![]);
        let second = Publication::staged(vec![]);
        let resource = PublicationResource::default();
        first.stage_local(&resource, || Ok(()), || {}).unwrap();
        second.stage_local(&resource, || Ok(()), || {}).unwrap();
        let mut resources = std::collections::BTreeSet::new();
        first.local_validate(&mut resources).unwrap();
        assert_eq!(
            second.local_validate(&mut resources),
            Err(crate::Error::InvalidDiscoveryBatch)
        );
        let foreign = first.clone();
        let result = std::thread::spawn(move || {
            foreign.local_validate(&mut Default::default())
        })
        .join()
        .unwrap();
        assert_eq!(result, Err(crate::Error::InvalidDiscoveryBatch));
        assert!(!first.is_visible());
        assert!(!second.is_visible());
    }
    #[test]
    fn failed_publication_drops_local_resources_with_last_owner() {
        let publication = Publication::staged(vec![]);
        let marker = std::rc::Rc::new(());
        let owned = marker.clone();
        publication
            .stage_local(
                &PublicationResource::default(),
                move || {
                    let _resource = &owned;
                    Ok(())
                },
                || {},
            )
            .unwrap();
        assert_eq!(std::rc::Rc::strong_count(&marker), 2);
        drop(publication);
        assert_eq!(std::rc::Rc::strong_count(&marker), 1);
    }
}

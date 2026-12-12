//! !Send状态只留在注册线程；Send的View只携带发布身份和线程约束
use super::*;
use std::{cell::RefCell, collections::BTreeMap};

type Check = Box<dyn Fn() -> crate::Result<()>>;
type Apply = Box<dyn FnOnce()>;
struct Participant {
    state: std::sync::Weak<State>,
    resource: PublicationResource,
    check: Check,
    apply: Option<Apply>,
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
        if let Some(error) = self.fault() {
            return Err(error);
        }
        let registration = LocalRegistration {
            thread: std::thread::current().id(),
            domain: PublicationDomain::current(),
        };
        let mut registered = self.0.local.lock().expect("发布线程锁");
        if self.is_visible()
            || registered
                .as_ref()
                .is_some_and(|owner| !owner.same_domain(&registration))
        {
            return Err(crate::Error::InvalidDiscoveryBatch);
        }
        *registered = Some(registration);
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
                    apply: Some(apply),
                });
        });
        Ok(())
    }
    pub(crate) fn local_validate(
        &self,
        resources: &mut std::collections::BTreeSet<usize>,
    ) -> crate::Result<()> {
        if let Some(error) = self.fault() {
            return Err(error);
        }
        if self
            .0
            .local
            .lock()
            .expect("发布线程锁")
            .as_ref()
            .is_some_and(|owner| owner.thread != std::thread::current().id())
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
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    (participant.check)()
                }))
                .map_err(|panic| {
                    crate::Error::TaskPanicked(format!(
                        "publication check: {}",
                        panic_message(panic)
                    ))
                })??;
            }
            Ok(())
        })
    }
    pub(crate) fn local_apply(&self) -> crate::Result<()> {
        let mut entries =
            LOCAL.with_borrow_mut(|local| local.remove(&self.local_key()));
        for entry in entries.iter_mut().flatten() {
            let Some(apply) = entry.apply.take() else {
                continue;
            };
            if let Err(panic) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(apply))
            {
                let error =
                    crate::Error::PublicationFault(panic_message(panic));
                *self.0.fault.lock().expect("发布故障锁") = Some(error.clone());
                self.record_shared_effect();
                LOCAL.with_borrow_mut(|local| {
                    local.insert(self.local_key(), entries.take().unwrap());
                });
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn submission_domain(
        publications: &[Self],
    ) -> crate::Result<Option<PublicationDomain>> {
        let current = std::thread::current().id();
        let mut target: Option<LocalRegistration> = None;
        for publication in publications {
            let local = publication.0.local.lock().expect("发布线程锁");
            let Some(local) = local.as_ref() else {
                continue;
            };
            if let Some(target) = &target {
                if !target.same_domain(local) {
                    return Err(crate::Error::InvalidDiscoveryBatch);
                }
            } else {
                target = Some(local.clone());
            }
        }
        match target {
            Some(target) if target.thread != current => {
                let domain =
                    target.domain.ok_or(crate::Error::InvalidDiscoveryBatch)?;
                if domain.thread() != target.thread {
                    return Err(crate::Error::InvalidDiscoveryBatch);
                }
                Ok(Some(domain))
            }
            _ => Ok(None),
        }
    }
}

fn panic_message(panic: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = panic.downcast_ref::<String>() {
        return message.clone();
    }
    panic
        .downcast_ref::<&str>()
        .copied()
        .unwrap_or("non-string panic payload")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_check_panic_is_explicit_and_keeps_publication_closed() {
        let publication = Publication::staged(vec![]);
        publication
            .stage_local(
                &PublicationResource::default(),
                || panic!("local check"),
                || panic!("must stay staged"),
            )
            .unwrap();
        assert_eq!(
            publication.local_validate(&mut Default::default()),
            Err(crate::Error::TaskPanicked(
                "publication check: local check".into()
            ))
        );
        assert!(!publication.is_visible());
        assert!(publication.fault().is_none());
    }

    #[test]
    fn local_apply_panic_retains_pending_participants_and_fault() {
        let publication = Publication::staged(vec![]);
        let retained = std::rc::Rc::new(());
        let participant = retained.clone();
        publication
            .stage_local(
                &PublicationResource::default(),
                || Ok(()),
                || panic!("local apply"),
            )
            .unwrap();
        publication
            .stage_local(
                &PublicationResource::default(),
                || Ok(()),
                move || drop(participant),
            )
            .unwrap();
        publication.local_validate(&mut Default::default()).unwrap();
        let error = crate::Error::PublicationFault("local apply".into());
        assert_eq!(publication.local_apply(), Err(error.clone()));
        assert_eq!(publication.fault(), Some(error.clone()));
        assert_eq!(
            publication.local_validate(&mut Default::default()),
            Err(error)
        );
        assert_eq!(std::rc::Rc::strong_count(&retained), 2);
        assert!(!publication.is_visible());
        assert!(publication.has_shared_effects());
        drop(publication);
        assert_eq!(std::rc::Rc::strong_count(&retained), 1);
    }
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

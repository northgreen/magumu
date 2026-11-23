//! 生产Provider跨能力配额；聊天、embedding、rerank共用同一信号量。
use crate::*;
use composition_compat::{GuestContext, ObjectRef, TypedEffect, component_interface};
use std::{cell::RefCell, collections::BTreeMap, sync::Arc};
use tokio::sync::Semaphore;

#[derive(composition_host::Component)]
pub struct ProviderBudget {
    #[input]
    pub slots: RefCell<BTreeMap<String, Arc<Semaphore>>>,
}
#[component_interface(namespace = "agent", name = "provider_budget", version = 1)]
impl ProviderBudget {
    pub fn register(&self, name: String, limit: u32) -> composition_compat::Result<()> {
        if name.is_empty() || limit == 0 || limit > 1024 {
            return Err(composition_compat::Error::InvalidOperation(
                "Provider配额无效".into(),
            ));
        }
        self.slots
            .borrow_mut()
            .entry(name)
            .or_insert_with(|| Arc::new(Semaphore::new(limit as usize)));
        Ok(())
    }
    pub async fn acquire(
        &self,
        context: GuestContext,
        name: String,
        observer: ObjectRef<super::model::ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let Some(semaphore) = self.slots.borrow().get(&name).cloned() else {
            return Ok(TypedEffect::read(Err(Error::Configuration(
                "Provider配额不存在".into(),
            ))));
        };
        let observer = super::model::ModelObserverClient::new(observer.object, context)?;
        let permit = tokio::select! {
            biased;
            _ = observer.cancelled() => return Ok(TypedEffect::read(Err(Error::Cancelled))),
            permit = semaphore.clone().acquire_owned() =>
                permit.map_err(|_| composition_compat::Error::InvalidOperation("配额关闭".into()))?,
        };
        Ok(TypedEffect::new(
            Ok(()),
            Box::new(move |_| {
                Box::pin(async move {
                    drop(permit);
                    Ok(())
                })
            }),
        ))
    }
}

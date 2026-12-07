//! 生产Provider跨能力配额；聊天、embedding、rerank共用同一信号量。
use crate::*;
use composition_compat::{
    GuestContext, ObjectRef, TypedEffect, component_interface,
};
use std::{cell::RefCell, collections::BTreeMap, sync::Arc};
use tokio::sync::Semaphore;

/// Application 内的 Provider 实际请求信号量权威，跨聊天与语义能力共享
#[derive(composition_host::Component)]
pub struct ProviderBudget {
    /// 按 Provider 名称保存的共享槽；借用不跨 acquire 的 await
    #[input]
    pub slots: RefCell<BTreeMap<String, Arc<Semaphore>>>,
}
#[component_interface(
    namespace = "agent",
    name = "provider_budget",
    version = 1
)]
impl ProviderBudget {
    /// 首次为 name 建立 limit 槽，重复注册保留原槽；非法范围为 InvalidOperation
    pub fn register(
        &self,
        name: String,
        limit: u32,
    ) -> composition_compat::Result<()> {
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
    /// 可取消地等待 name 配额，TypedEffect undo 归还许可
    ///
    /// 等待不持 RefCell 借用；取消为内层 Cancelled，缺失槽为 Configuration
    /// 调用方应在唤醒取消观察者后排空短 Scope，避免清理循环等待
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
        let observer =
            super::model::ModelObserverClient::new(observer.object, context)?;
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

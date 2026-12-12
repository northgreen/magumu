//! Journal owner 的只读历史对象；后台查询共用原 Storage 和连接。
use super::journal::Storage;
use crate::journal::history::HistoryStore;
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use magumu_session_api::LocalFuture;
use magumu_session_api::components::history::{
    HistoryService as ContractService, HistoryServiceBackend,
};
use magumu_session_api::history::*;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// 只读服务与写入服务共用同一受管 owner 的唯一存储。
struct HistoryService {
    owner: Arc<Mutex<Storage>>,
}

/// 作为 JournalService 的额外导出，共用其排空及释放顺序。
pub(super) fn export(
    owner: Arc<Mutex<Storage>>,
    context: GuestContext,
    executor: &LocalExecutor,
) -> composition_compat::Result<Object> {
    let backend = Rc::new(HistoryService { owner });
    Rc::new(ContractService::new(backend)).export_owned(
        executor,
        context.core_owner(),
        magumu_session_api::components::history::contract().interface,
    )
}

impl HistoryServiceBackend for HistoryService {
    fn latest(
        &self,
        scope: HistoryScope,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<FrozenView>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(run(owner, move |store| store.latest(&scope)).await)
        })
    }

    fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<MetadataPage>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(run(owner, move |store| {
                store.directory(&view, cursor.as_ref(), budget)
            })
            .await)
        })
    }

    fn read(
        &self,
        view: FrozenView,
        message: u64,
        field: BodyField,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<BodyPage>>> {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(run(owner, move |store| {
                store.read(&view, message, field, cursor.as_ref(), budget)
            })
            .await)
        })
    }

    fn version(
        &self,
        view: FrozenView,
        message: u64,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<u64>>> {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(run(owner, move |store| store.version(&view, message)).await)
        })
    }
}

async fn run<T, F>(owner: Arc<Mutex<Storage>>, operation: F) -> HistoryResult<T>
where
    T: Send + 'static,
    F: FnOnce(&HistoryStore) -> HistoryResult<T> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let storage = owner.lock().map_err(|_| HistoryError::WorkerFailed)?;
        operation(storage.journal.history()?)
    })
    .await
    .map_err(|_| HistoryError::WorkerFailed)?
}

#[cfg(test)]
mod tests;

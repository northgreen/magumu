//! Journal owner 的只读历史对象；后台查询共用原 Storage 和连接。
use super::journal::{Storage, execute_read};
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use magumu_session_api::LocalFuture;
use magumu_session_api::SourceEntry;
use magumu_session_api::components::history::{
    HistoryService as ContractService, HistoryServiceBackend,
};
use magumu_session_api::history::*;
use magumu_session_api::source_work::OwnedSourceSegment;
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
    fn read_messages(
        &self,
        view: FrozenView,
        sources: Vec<SourceEntry>,
        max_bytes: usize,
    ) -> LocalFuture<
        composition_compat::Result<HistoryResult<OwnedSourceSegment>>,
    > {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.history()?.read_messages(&view, sources, max_bytes)
            })
            .await)
        })
    }

    fn window(
        &self,
        view: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<MetadataWindow>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.history()?.window(&view, anchor, backwards, budget)
            })
            .await)
        })
    }
    fn latest(
        &self,
        scope: HistoryScope,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<FrozenView>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.history()?.latest(&scope)
            })
            .await)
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
            Ok(execute_read(owner, move |journal| {
                journal.history()?.directory(&view, cursor.as_ref(), budget)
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
            Ok(execute_read(owner, move |journal| {
                journal.history()?.read(
                    &view,
                    message,
                    field,
                    cursor.as_ref(),
                    budget,
                )
            })
            .await)
        })
    }

    fn read_content_before(
        &self,
        view: FrozenView,
        message: u64,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<ContentPage>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.history()?.read_content_before(
                    &view,
                    message,
                    before_chunk,
                    budget,
                )
            })
            .await)
        })
    }

    fn message_size(
        &self,
        view: FrozenView,
        message: u64,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<u64>>> {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.history()?.message_size(&view, message)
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
            Ok(execute_read(owner, move |journal| {
                journal.history()?.version(&view, message)
            })
            .await)
        })
    }
}

#[cfg(test)]
mod tests;

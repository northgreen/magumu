//! 实体分页与原文分页共用 Journal owner 的连接和排空流程。
use super::journal::{Storage, execute_read};
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use magumu_session_api::LocalFuture;
use magumu_session_api::components::entities::{
    EntityService as ContractService, EntityServiceBackend,
};
use magumu_session_api::entity_query::*;
use magumu_session_api::history::{HistoryResult, PageBudget};
use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

struct EntityService {
    owner: Arc<Mutex<Storage>>,
}

/// 只读对象与 Journal 写入一同退役，查询保持原组件的代码租约。
pub(super) fn export(
    owner: Arc<Mutex<Storage>>,
    context: GuestContext,
    executor: &LocalExecutor,
) -> composition_compat::Result<Object> {
    let backend = Rc::new(EntityService { owner });
    Rc::new(ContractService::new(backend)).export_owned(
        executor,
        context.core_owner(),
        magumu_session_api::components::entities::contract().interface,
    )
}

impl EntityServiceBackend for EntityService {
    fn active(
        &self,
        view: EntityView,
        kind: ActiveKind,
        cursor: Option<ActiveCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<ActivePage>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.active(&view, kind, cursor.as_ref(), budget)
            })
            .await)
        })
    }

    fn view(
        &self,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<EntityView>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, |journal| journal.entity_view()).await)
        })
    }

    fn directory(
        &self,
        view: EntityView,
        namespace: String,
        owner: String,
        cursor: Option<EntityDirectoryCursor>,
        budget: PageBudget,
    ) -> LocalFuture<
        composition_compat::Result<HistoryResult<EntityDirectoryPage>>,
    > {
        let storage = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(storage, move |journal| {
                journal.entity_directory(
                    &view,
                    &namespace,
                    &owner,
                    cursor.as_ref(),
                    budget,
                )
            })
            .await)
        })
    }

    fn read(
        &self,
        view: EntityView,
        key: EntityKey,
        cursor: Option<EntityBodyCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<EntityBodyPage>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.entity_read(&view, &key, cursor.as_ref(), budget)
            })
            .await)
        })
    }

    fn changes(
        &self,
        view: EntityView,
        after_generation: u64,
        cursor: Option<EntityChangeCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<EntityChangePage>>>
    {
        let owner = self.owner.clone();
        Box::pin(async move {
            Ok(execute_read(owner, move |journal| {
                journal.entity_changes(
                    &view,
                    after_generation,
                    cursor.as_ref(),
                    budget,
                )
            })
            .await)
        })
    }
}

#[cfg(test)]
mod tests;

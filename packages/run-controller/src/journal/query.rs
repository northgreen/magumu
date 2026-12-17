//! 实体查询只转交稳定 Journal 中的版本化存储。
use super::{Journal, entities::EntityJournal};
use crate::components::journal::session_load::{
    ExactRunPayload, RunPayloadIdentity, RunPayloadPart,
};
use magumu_session_api::entity_query::*;
use magumu_session_api::history::{HistoryError, HistoryResult, PageBudget};

impl Journal {
    pub(crate) fn capture_retained_runs(
        &self,
    ) -> crate::Result<Option<crate::coordinator::snapshot_export::RetainedRuns>>
    {
        if self.run_payloads.is_empty() {
            return Ok(None);
        }
        let root = self.entity_view().map_err(|error| {
            crate::Error::Io(format!("Journal 冷 Run 根读取失败：{error}"))
        })?;
        Ok(Some(crate::coordinator::snapshot_export::RetainedRuns {
            root,
            request_counts: self.run_payloads.request_counts().clone(),
        }))
    }

    /// Read one exact Run payload through the host export service.
    pub(crate) fn export_run_payload(
        &self,
        view: EntityView,
        expected: RunPayloadIdentity,
        part: RunPayloadPart,
    ) -> HistoryResult<ExactRunPayload> {
        let count = self
            .run_payloads
            .request_count(expected.run)
            .ok_or(HistoryError::MissingSource)?;
        if matches!(part, RunPayloadPart::Request(ordinal) if ordinal >= count)
        {
            return Err(HistoryError::MissingSource);
        }
        self.entity_database()?
            .export_run_payload(view, expected, part)
    }
    /// 读取当前根活动页；旧根返回 Conflict，由调用者重取 view。
    pub(crate) fn active(
        &self,
        view: &EntityView,
        kind: ActiveKind,
        cursor: Option<&ActiveCursor>,
        budget: PageBudget,
    ) -> HistoryResult<ActivePage> {
        self.entity_database()?.active(view, kind, cursor, budget)
    }

    /// 取得已确认的实体根，内存模式明确返回 NotDurable。
    pub(crate) fn entity_view(&self) -> HistoryResult<EntityView> {
        self.entity_database()?.entity_view()
    }

    /// 根据固定根及查询空间读取目录页。
    pub(crate) fn entity_directory(
        &self,
        view: &EntityView,
        namespace: &str,
        owner: &str,
        cursor: Option<&EntityDirectoryCursor>,
        budget: PageBudget,
    ) -> HistoryResult<EntityDirectoryPage> {
        self.entity_database()?
            .entity_directory(view, namespace, owner, cursor, budget)
    }

    /// 读取指定版本的正文片段，调用方仅持有当前页。
    pub(crate) fn entity_read(
        &self,
        view: &EntityView,
        key: &EntityKey,
        cursor: Option<&EntityBodyCursor>,
        budget: PageBudget,
    ) -> HistoryResult<EntityBodyPage> {
        self.entity_database()?
            .entity_read(view, key, cursor, budget)
    }

    /// 读取固定上界内的变更，完成全部页面后推进消费者水位。
    pub(crate) fn entity_changes(
        &self,
        view: &EntityView,
        after_generation: u64,
        cursor: Option<&EntityChangeCursor>,
        budget: PageBudget,
    ) -> HistoryResult<EntityChangePage> {
        self.entity_database()?.entity_changes(
            view,
            after_generation,
            cursor,
            budget,
        )
    }

    fn entity_database(&self) -> HistoryResult<&EntityJournal> {
        self.database.as_ref().ok_or(HistoryError::NotDurable)
    }
}

use super::{
    Storage, bridge,
    read::{execute, execute_with_error},
};
use crate::{
    Error, Id, RecoveryError, RequestRecord, Result, Session,
    journal::RunMetadata,
};
use composition_compat::{
    ComponentValue, Contract, ExportObject, GuestContext, LocalExecutor,
    Object, component_interface,
};
use magumu_session_api::{
    entity_query::EntityView,
    history::{HistoryError, HistoryResult},
};
use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

pub(crate) const INTERFACE: &str = "app.journal_session_load/v4";

struct SessionLoad {
    owner: Arc<Mutex<Storage>>,
}

#[component_interface(
    namespace = "app",
    name = "journal_session_load",
    version = 4
)]
impl SessionLoad {
    /// Read the confirmed owner and task of an exact Run.
    pub async fn run_metadata(
        &self,
        run: Id,
    ) -> composition_compat::Result<Result<RunMetadata>> {
        Ok(execute_with_error(
            self.owner.clone(),
            || Error::Io("Journal Run 元数据读取失败".into()),
            move |journal| journal.load_run_metadata(run),
        )
        .await)
    }

    /// Resolve the legacy fallback in the persisted root before loading text.
    pub async fn locate_legacy_run(
        &self,
        run: Id,
    ) -> composition_compat::Result<Result<Option<Id>>> {
        Ok(execute_with_error(
            self.owner.clone(),
            || Error::Io("Journal旧运行定位后台任务失败".into()),
            move |journal| journal.legacy_message_session(run),
        )
        .await)
    }

    /// Locate the first archived match absent from the live Actor state.
    pub async fn locate_retained_run(
        &self,
        run: Id,
    ) -> composition_compat::Result<Result<Option<Id>>> {
        Ok(execute_with_error(
            self.owner.clone(),
            || Error::Io("Journal 冷会话定位失败".into()),
            move |journal| journal.retained_legacy_message_session(run),
        )
        .await)
    }

    pub async fn load(
        &self,
        id: Id,
    ) -> composition_compat::Result<Result<Session>> {
        Ok(execute_with_error(
            self.owner.clone(),
            || Error::Io("Journal会话读取后台任务失败".into()),
            move |journal| journal.load_session(id),
        )
        .await)
    }
}

pub(super) fn contract() -> Contract {
    SessionLoad::contract()
}

pub(super) fn export(
    owner: Arc<Mutex<Storage>>,
    context: &GuestContext,
    executor: &LocalExecutor,
) -> composition_compat::Result<Object> {
    Rc::new(SessionLoad { owner }).export_owned(
        executor,
        context.core_owner(),
        contract().interface,
    )
}

#[allow(dead_code, reason = "the consumer is not wired into startup yet")]
pub(crate) async fn load_session(
    caller: &GuestContext,
    id: Id,
) -> Result<Session> {
    let object = caller.require_object(INTERFACE).await.map_err(bridge)?;
    let client =
        SessionLoadClient::new(object, caller.clone()).map_err(bridge)?;
    client.load(id).await.map_err(bridge)?
}

pub(crate) const EXPORT: &str = "app.journal_session_export/v2";
// The v2 reader transfers one complete encoded payload per call.
pub(crate) const RUN_EXPORT_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

/// One address within a Run selected by the host export capture.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ComponentValue)]
#[component_value(name = "app.journal_run_payload_part", version = 1)]
pub(crate) enum RunPayloadPart {
    Prompt,
    Request(usize),
}

/// Identity of the retained Run in the host capture and the confirmed root.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ComponentValue)]
#[component_value(name = "app.journal_run_payload_identity", version = 1)]
pub(crate) struct RunPayloadIdentity {
    pub(crate) run: Id,
    pub(crate) agent: Id,
    pub(crate) task: Id,
    pub(crate) lease: u64,
}

/// One prompt or one request at its zero-based ordinal.
#[derive(Debug, ComponentValue)]
#[component_value(name = "app.journal_run_payload", version = 1)]
pub(crate) enum RunPayload {
    Prompt(String),
    Request(usize, Box<RequestRecord>),
}

/// A verified payload and its root and Run bindings.
#[derive(Debug, ComponentValue)]
#[component_value(name = "app.journal_exact_run_payload", version = 1)]
pub(crate) struct ExactRunPayload {
    pub(crate) root: EntityView,
    pub(crate) owner: RunPayloadIdentity,
    pub(crate) payload: RunPayload,
}

struct SessionExport {
    owner: Arc<Mutex<Storage>>,
}

#[component_interface(
    namespace = "app",
    name = "journal_session_export",
    version = 2
)]
impl SessionExport {
    /// Read one retained Run payload at the host's authorized capture root.
    pub async fn run_payload(
        &self,
        view: EntityView,
        expected: RunPayloadIdentity,
        part: RunPayloadPart,
    ) -> composition_compat::Result<HistoryResult<ExactRunPayload>> {
        Ok(execute(self.owner.clone(), move |journal| {
            journal.export_run_payload(view, expected, part)
        })
        .await)
    }

    pub async fn retained_ids(
        &self,
    ) -> composition_compat::Result<Result<Vec<Id>>> {
        Ok(execute_with_error(
            self.owner.clone(),
            export_worker_failed,
            |journal| Ok(journal.retained_sessions().iter().copied().collect()),
        )
        .await)
    }

    pub async fn load_retained(
        &self,
        id: Id,
    ) -> composition_compat::Result<Result<Option<Session>>> {
        Ok(execute_with_error(
            self.owner.clone(),
            export_worker_failed,
            move |journal| {
                if !journal.retained_sessions().contains(&id) {
                    return Ok(None);
                }
                journal.load_session(id).map(Some)
            },
        )
        .await)
    }
}

fn export_worker_failed() -> Error {
    Error::Io("Journal冷会话导出后台任务失败".into())
}

pub(super) fn export_contract() -> Contract {
    SessionExport::contract()
}

pub(super) fn export_retained(
    owner: Arc<Mutex<Storage>>,
    context: &GuestContext,
    executor: &LocalExecutor,
) -> composition_compat::Result<Object> {
    Rc::new(SessionExport { owner }).export_owned(
        executor,
        context.core_owner(),
        export_contract().interface,
    )
}

pub(crate) struct RetainedSessions(SessionExportClient);

impl RetainedSessions {
    pub(crate) async fn bind(caller: GuestContext) -> Result<Self> {
        let object =
            caller.require_object(EXPORT).await.map_err(export_bridge)?;
        SessionExportClient::new(object, caller)
            .map(Self)
            .map_err(export_bridge)
    }

    pub(crate) async fn ids(&self) -> Result<Vec<Id>> {
        self.0.retained_ids().await.map_err(export_bridge)?
    }

    pub(crate) async fn load(&self, id: Id) -> Result<Option<Session>> {
        self.0.load_retained(id).await.map_err(export_bridge)?
    }

    pub(crate) async fn load_run_payload(
        &self,
        view: &EntityView,
        expected: RunPayloadIdentity,
        part: RunPayloadPart,
    ) -> Result<ExactRunPayload> {
        self.0
            .run_payload(view.clone(), expected, part)
            .await
            .map_err(export_bridge)?
            .map_err(run_payload_error)
    }
}

pub(crate) fn export_bridge(error: composition_compat::Error) -> Error {
    match error {
        composition_compat::Error::CapabilityRevoked => {
            Error::PermissionDenied("Journal 导出授权已撤销".into())
        }
        composition_compat::Error::Closed => Error::Interrupted,
        error => Error::Protocol(format!("Journal 导出调用失败：{error}")),
    }
}

fn run_payload_error(error: HistoryError) -> Error {
    let recovery = match error {
        HistoryError::Closed => return Error::Interrupted,
        HistoryError::InvalidCursor | HistoryError::Conflict => {
            RecoveryError::SourceChanged
        }
        HistoryError::NotDurable => RecoveryError::NotDurable,
        HistoryError::MissingSource => RecoveryError::MissingSource,
        HistoryError::SourceDeleted => RecoveryError::SourceDeleted,
        HistoryError::BudgetExceeded => RecoveryError::BudgetExceeded,
        error => return Error::Io(format!("Journal 冷 Run 读取失败：{error}")),
    };
    Error::Recovery(recovery)
}

#[cfg(test)]
mod tests;

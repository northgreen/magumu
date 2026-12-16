use super::{Storage, bridge, read::execute_with_error};
use crate::{Error, Id, Result, Session, journal::RunMetadata};
use composition_compat::{
    Contract, ExportObject, GuestContext, LocalExecutor, Object,
    component_interface,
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

pub(crate) const EXPORT: &str = "app.journal_session_export/v1";

struct SessionExport {
    owner: Arc<Mutex<Storage>>,
}

#[component_interface(
    namespace = "app",
    name = "journal_session_export",
    version = 1
)]
impl SessionExport {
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
        let object = caller.require_object(EXPORT).await.map_err(bridge)?;
        SessionExportClient::new(object, caller)
            .map(Self)
            .map_err(bridge)
    }

    pub(crate) async fn ids(&self) -> Result<Vec<Id>> {
        self.0.retained_ids().await.map_err(bridge)?
    }

    pub(crate) async fn load(&self, id: Id) -> Result<Option<Session>> {
        self.0.load_retained(id).await.map_err(bridge)?
    }
}

#[cfg(test)]
mod tests;

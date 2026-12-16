use crate::components::journal::session_load::{EXPORT, RetainedSessions};
use crate::{Error, Result, Snapshot};
use composition_compat::GuestContext;
use composition_host::LocalHost;
use std::future::Future;

pub(crate) async fn read(
    host: &LocalHost,
    owner: Option<&GuestContext>,
    capture: impl AsyncFnMut() -> Result<Snapshot>,
) -> Result<Snapshot> {
    let name = "coordinator.snapshot.export";
    let dependencies = vec![EXPORT.into()];
    let scope = match owner {
        Some(owner) => host.scope_in(owner, name, dependencies).await,
        None => host.scope(name, dependencies).await,
    }
    .map_err(bridge)?;
    let result = async {
        let retained = RetainedSessions::bind(scope.context()).await?;
        assemble(|| retained.ids(), capture, |id| retained.load(id)).await
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|snapshot| cleanup.map(|_| snapshot))
}

async fn assemble<L>(
    mut retained_ids: impl AsyncFnMut() -> Result<Vec<crate::Id>>,
    mut capture: impl AsyncFnMut() -> Result<Snapshot>,
    mut load: impl FnMut(crate::Id) -> L,
) -> Result<Snapshot>
where
    L: Future<Output = Result<Option<crate::Session>>>,
{
    // Retention only shrinks during a runtime. A retained row is immutable
    // until promotion; a vanished row must never be replaced by its new body.
    'capture: for _ in 0..3 {
        let ids = retained_ids().await?;
        let mut snapshot = capture().await?;
        for id in ids {
            if snapshot.sessions.contains_key(&id) {
                continue;
            }
            let Some(session) = load(id).await? else {
                continue 'capture;
            };
            snapshot.sessions.insert(id, session);
        }
        return Ok(snapshot);
    }
    Err(Error::InvalidTransition(
        "导出快照期间冷会话持续晋升，请重试".into(),
    ))
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("冷会话导出调用失败：{error}"))
}

#[cfg(test)]
mod tests;

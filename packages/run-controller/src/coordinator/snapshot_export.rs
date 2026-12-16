use crate::components::journal::session_load::{
    EXPORT, ExactRunPayload, RetainedSessions, RunPayload, RunPayloadIdentity,
    RunPayloadPart,
};
use crate::{Error, Id, Result, Snapshot};
use composition_compat::GuestContext;
use composition_host::LocalHost;
use magumu_session_api::entity_query::EntityView;
use std::collections::BTreeMap;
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

/// Rebuild retained payloads on an owned compatibility export capture.
/// `root` and `request_counts` travel with the Actor capture. For a live
/// capture the confirmed root may be older than the capture itself.
/// `read` is a private, authorized Journal reader. It must check retention,
/// read from the requested root, and return the observed binding and identity.
/// Reads are sequential and limited to one prompt and the captured ordinals
/// per retained Run. The caller rechecks authorization before release.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "awaits managed export wiring")
)]
pub(crate) async fn hydrate_run_payloads(
    mut snapshot: Snapshot,
    root: &EntityView,
    request_counts: &BTreeMap<Id, usize>,
    mut read: impl AsyncFnMut(
        &EntityView,
        RunPayloadIdentity,
        RunPayloadPart,
    ) -> Result<ExactRunPayload>,
) -> Result<Snapshot> {
    if request_counts.is_empty() {
        return Ok(snapshot);
    }
    check_run_capture(&snapshot, root, request_counts)?;
    for (&id, &count) in request_counts {
        let run = snapshot.runs.get_mut(&id).expect("validated Run header");
        let owner = RunPayloadIdentity {
            run: id,
            agent: run.agent,
            task: run.task,
            lease: run.lease,
        };
        let prompt = read(root, owner, RunPayloadPart::Prompt).await?;
        match prompt.check(root, owner)? {
            RunPayload::Prompt(text) => run.prompt = text,
            _ => return Err(wrong_payload()),
        }
        for ordinal in 0..count {
            let request =
                read(root, owner, RunPayloadPart::Request(ordinal)).await?;
            match request.check(root, owner)? {
                RunPayload::Request(found, record) if found == ordinal => {
                    run.requests.push(*record);
                }
                _ => return Err(wrong_payload()),
            }
        }
    }
    Ok(snapshot)
}

fn check_run_capture(
    snapshot: &Snapshot,
    root: &EntityView,
    counts: &BTreeMap<Id, usize>,
) -> Result<()> {
    use crate::RunState::*;
    if root.sequence > snapshot.sequence || root.next_id > snapshot.next_id {
        return Err(Error::InvalidTransition("冷 Run 根晚于导出快照".into()));
    }
    for &id in counts.keys() {
        let Some(run) = snapshot.runs.get(&id) else {
            return Err(Error::InvalidTransition(format!(
                "冷 Run {id} 缺少头部"
            )));
        };
        if run.id != id
            || id >= root.next_id
            || !matches!(
                run.state,
                Completed | Cancelled | Failed | Interrupted
            )
            || !run.prompt.is_empty()
            || !run.requests.is_empty()
        {
            return Err(Error::InvalidTransition(format!(
                "冷 Run {id} 头部与保留记录冲突"
            )));
        }
    }
    Ok(())
}

impl ExactRunPayload {
    fn check(
        self,
        root: &EntityView,
        owner: RunPayloadIdentity,
    ) -> Result<RunPayload> {
        if &self.root != root || self.owner != owner {
            return Err(wrong_payload());
        }
        Ok(self.payload)
    }
}

fn wrong_payload() -> Error {
    Error::Protocol("冷 Run 导出返回的根或实体地址不匹配".into())
}

#[cfg(test)]
mod run_payload_tests;

use crate::{CollaborationTaskSnapshotExt, Id, Message, Snapshot};

pub(crate) trait CollaborationVisibilitySnapshotExt {
    fn collaboration_source_allowed(
        &self,
        agent: Id,
        session: Id,
        ordinal: usize,
    ) -> bool;
}
impl CollaborationVisibilitySnapshotExt for Snapshot {
    fn collaboration_source_allowed(
        &self,
        agent: Id,
        session: Id,
        ordinal: usize,
    ) -> bool {
        let messages = self
            .sessions
            .get(&session)
            .map(|value| value.messages.as_slice());
        collaboration_source_allowed(self, agent, session, ordinal, messages)
    }
}

pub(crate) fn collaboration_source_allowed(
    snapshot: &Snapshot,
    agent: Id,
    session: Id,
    ordinal: usize,
    messages: Option<&[Message]>,
) -> bool {
    // Apply the same provenance rules to live and retained sessions.
    if snapshot.collaboration.origins.is_empty()
        && snapshot.collaboration.tasks.is_empty()
    {
        return true;
    }
    let run = messages
        .and_then(|messages| messages.get(ordinal))
        .and_then(|message| message.run);
    let task_group = run
        .and_then(|run| snapshot.runs.get(&run))
        .and_then(|run| snapshot.collaboration_task_link(run.task))
        .map(|link| link.group);
    let origin_runs = snapshot
        .collaboration
        .origins
        .iter()
        .filter(|origin| origin.session == session)
        .map(|origin| {
            let run = messages
                .and_then(|messages| messages.get(origin.ordinal))
                .and_then(|message| message.run);
            (origin.ordinal, run)
        })
        .collect();
    magumu_collaboration::source_allowed(
        &snapshot.collaboration,
        &magumu_collaboration::SourceInput {
            agent,
            session,
            ordinal,
            run,
            task_group,
            origin_runs,
        },
    )
}

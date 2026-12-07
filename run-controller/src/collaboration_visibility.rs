use crate::{CollaborationTaskSnapshotExt, Id, Snapshot};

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
        let messages = self.sessions.get(&session).map(|value| &value.messages);
        let run = messages
            .and_then(|messages| messages.get(ordinal))
            .and_then(|message| message.run);
        let task_group = run
            .and_then(|run| self.runs.get(&run))
            .and_then(|run| self.collaboration_task_link(run.task))
            .map(|link| link.group);
        let origin_runs = self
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
            &self.collaboration,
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
}

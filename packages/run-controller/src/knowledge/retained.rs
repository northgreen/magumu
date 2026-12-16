use super::*;
use crate::journal::{Journal, history::MetadataKey};
use magumu_session_api::history::{HistoryError, HistoryResult, HistoryScope};

#[derive(Default)]
pub(crate) struct RetainedSources(BTreeMap<(String, Id), SessionProofs>);

#[derive(Default)]
struct SessionProofs {
    sources: BTreeMap<u64, SourceProof>,
    origin_runs: BTreeMap<usize, Option<Id>>,
}

struct SourceProof {
    source: SourceRef,
    ordinal: usize,
    run: Option<Id>,
}

impl RetainedSources {
    /// Collect only the requested provenance on the Journal I/O owner.
    pub(crate) fn read(
        journal: &Journal,
        candidates: Vec<SourceRef>,
        origins: &[(Id, usize)],
    ) -> HistoryResult<Self> {
        let mut requests = BTreeMap::<_, BTreeSet<_>>::new();
        for source in candidates {
            if journal.retained_sessions().contains(&source.session) {
                requests
                    .entry((source.project.id, source.session))
                    .or_default()
                    .insert(source.message);
            }
        }
        let mut verified = BTreeMap::new();
        for ((project, session), messages) in requests {
            let scope = HistoryScope { project, session };
            let ordinals = origins.iter().filter_map(|&(id, ordinal)| {
                (id == session).then_some(ordinal)
            });
            let proofs =
                read_scope(journal, &scope, messages, ordinals.collect())?;
            verified.insert((scope.project, session), proofs);
        }
        Ok(Self(verified))
    }

    pub(super) fn discard_live(&mut self, snapshot: &Snapshot) {
        self.0
            .retain(|(_, session), _| !snapshot.sessions.contains_key(session));
    }

    pub(super) fn allows(
        &self,
        snapshot: &Snapshot,
        agent: Id,
        source: &SourceRef,
    ) -> bool {
        let Some(session) =
            self.0.get(&(source.project.id.clone(), source.session))
        else {
            return false;
        };
        let Some(proof) = session.sources.get(&source.message) else {
            return false;
        };
        if proof.source != *source {
            return false;
        }
        let Some(origin_runs) = session.origin_runs(snapshot, proof) else {
            return false;
        };
        let task_group = proof
            .run
            .and_then(|run| snapshot.runs.get(&run))
            .and_then(|run| snapshot.collaboration_task_link(run.task))
            .map(|link| link.group);
        magumu_collaboration::source_allowed(
            &snapshot.collaboration,
            &magumu_collaboration::SourceInput {
                agent,
                session: source.session,
                ordinal: proof.ordinal,
                run: proof.run,
                task_group,
                origin_runs,
            },
        )
    }
}

impl SessionProofs {
    fn origin_runs(
        &self,
        snapshot: &Snapshot,
        proof: &SourceProof,
    ) -> Option<Vec<(usize, Option<Id>)>> {
        if proof.run.is_none() {
            return Some(Vec::new());
        }
        snapshot
            .collaboration
            .origins
            .iter()
            .filter(|origin| origin.session == proof.source.session)
            .map(|origin| {
                self.origin_runs
                    .get(&origin.ordinal)
                    .map(|&run| (origin.ordinal, run))
            })
            .collect()
    }
}

fn read_scope(
    journal: &Journal,
    scope: &HistoryScope,
    messages: BTreeSet<u64>,
    origins: BTreeSet<usize>,
) -> HistoryResult<SessionProofs> {
    let history = journal.history()?;
    let view = match history.latest(scope) {
        Ok(view) => view,
        Err(HistoryError::MissingSource) => return Ok(SessionProofs::default()),
        Err(error) => return Err(error),
    };
    let mut proofs = SessionProofs::default();
    for message in messages {
        let Some(item) =
            history.lookup_metadata(&view, MetadataKey::Message(message))?
        else {
            continue;
        };
        if item.source.message != message
            || item.source.session != scope.session
            || item.source.project.id != scope.project
        {
            return Err(HistoryError::StorageCorrupt);
        }
        let run = match item.presentation {
            Some(presentation) => presentation.run,
            None => {
                journal.retained_message_run(scope.session, item.ordinal)?
            }
        };
        let ordinal = usize::try_from(item.ordinal)
            .map_err(|_| HistoryError::StorageCorrupt)?;
        proofs.sources.insert(
            message,
            SourceProof {
                source: item.source,
                ordinal,
                run,
            },
        );
    }
    for ordinal in origins {
        let key =
            u64::try_from(ordinal).map_err(|_| HistoryError::StorageCorrupt)?;
        let Some(item) =
            history.lookup_metadata(&view, MetadataKey::Ordinal(key))?
        else {
            continue;
        };
        if item.ordinal != key
            || item.source.session != scope.session
            || item.source.project.id != scope.project
        {
            return Err(HistoryError::StorageCorrupt);
        }
        let run = match item.presentation {
            Some(presentation) => presentation.run,
            None => journal.retained_message_run(scope.session, key)?,
        };
        proofs.origin_runs.insert(ordinal, run);
    }
    Ok(proofs)
}

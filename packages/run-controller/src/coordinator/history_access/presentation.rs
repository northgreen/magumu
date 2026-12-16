//! Project legacy headers only after the Actor binds the page's sources.
use super::*;
use magumu_session_api::SourceEntry;
use magumu_session_api::history::HistoryPresentation;

impl Engine {
    pub(crate) fn history_presentations(
        &self,
        request: &HistoryReadCheck,
    ) -> Result<Vec<HistoryPresentation>> {
        let grant = self.history_read_grant(request)?;
        let session = &self.snapshot.sessions[&grant.session];
        request
            .sources
            .iter()
            .map(|source| legacy_header(session, source.ordinal))
            .collect()
    }
}

fn legacy_header(
    session: &Session,
    ordinal: usize,
) -> Result<HistoryPresentation> {
    let message = session
        .messages
        .get(ordinal)
        .ok_or(Error::Recovery(RecoveryError::MissingSource))?;
    if message.role.len() > 64
        || message.call_id.as_ref().is_some_and(|id| id.len() > 1024)
    {
        return Err(Error::Recovery(RecoveryError::BudgetExceeded));
    }
    Ok(HistoryPresentation::from_message(message))
}

impl ActorClient {
    pub(crate) async fn raw_history_presentations(
        &self,
        grant: HistoryReadGrant,
        sources: Vec<SourceEntry>,
    ) -> Result<Vec<HistoryPresentation>> {
        self.wait_ready().await?;
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(Input::HistoryPresentations {
                request: HistoryReadCheck {
                    agent: grant.agent,
                    expected: Some(grant),
                    sources,
                },
                reply,
            })
            .await
            .map_err(|_| Error::Interrupted)?;
        receive.await.map_err(|_| Error::Interrupted)?
    }
}

//! 每页读取前后的来源核验只读取当前单写者元数据。
use super::*;
use magumu_session_api::history_access::{HistoryReadCheck, HistoryReadGrant};
mod presentation;
#[cfg(test)]
mod tests;
mod tool;

impl Engine {
    pub(crate) fn history_read_grant(
        &self,
        request: &HistoryReadCheck,
    ) -> Result<HistoryReadGrant> {
        if request.sources.len() > 256 {
            return Err(Error::InvalidArguments("来源核验页最多256项".into()));
        }
        let (grant, session) =
            self.history_identity(request.agent, request.expected.as_ref())?;
        self.check_history_sources(&grant, session, &request.sources)?;
        Ok(grant)
    }

    pub(super) fn history_read_range(
        &self,
        expected: HistoryReadGrant,
        start: usize,
        count: usize,
    ) -> Result<Vec<SourceEntry>> {
        use magumu_session_api::history::MAX_MESSAGE_BATCH_ITEMS;
        if !(1..=MAX_MESSAGE_BATCH_ITEMS).contains(&count) {
            return Err(Error::InvalidArguments("无效的历史消息批大小".into()));
        }
        let end = start
            .checked_add(count)
            .ok_or(Error::Recovery(RecoveryError::MissingSource))?;
        let (grant, session) =
            self.history_identity(expected.agent, Some(&expected))?;
        let sources = session
            .recovery
            .sources
            .get(start..end)
            .ok_or(Error::Recovery(RecoveryError::MissingSource))?;
        if sources
            .iter()
            .zip(start..end)
            .any(|(source, ordinal)| source.ordinal != ordinal)
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        self.check_history_sources(&grant, session, sources)?;
        Ok(sources.to_vec())
    }

    fn history_identity(
        &self,
        agent_id: Id,
        expected: Option<&HistoryReadGrant>,
    ) -> Result<(HistoryReadGrant, &Session)> {
        if self.stopping {
            return Err(Error::Interrupted);
        }
        let agent = self
            .snapshot
            .subject(agent_id)
            .ok_or_else(|| Error::Unknown(agent_id.to_string()))?;
        let session = self
            .snapshot
            .sessions
            .get(&agent.session)
            .ok_or_else(|| Error::Unknown(agent.session.to_string()))?;
        let grant = HistoryReadGrant {
            agent: agent_id,
            session: session.id,
            project: session.recovery.project.id.clone(),
            context_revision: session.context_revision,
            policy_revision: self.snapshot.approval.revision,
        };
        if let Some(expected) = expected {
            if expected.agent != grant.agent
                || expected.session != grant.session
                || expected.project != grant.project
            {
                return Err(Error::PermissionDenied(
                    "历史读取身份已改变".into(),
                ));
            }
            if expected.context_revision != grant.context_revision
                || expected.policy_revision != grant.policy_revision
            {
                return Err(Error::Conflict {
                    expected: expected.context_revision,
                    actual: grant.context_revision,
                });
            }
        }
        Ok((grant, session))
    }

    fn check_history_sources(
        &self,
        grant: &HistoryReadGrant,
        session: &Session,
        sources: &[SourceEntry],
    ) -> Result<()> {
        for source in sources {
            if source.reference.project.id != grant.project
                || source.reference.session != grant.session
                || session.recovery.sources.get(source.ordinal) != Some(source)
            {
                return Err(Error::Recovery(RecoveryError::SourceChanged));
            }
            if session
                .recovery
                .deleted_sources
                .contains(&source.reference.message)
            {
                return Err(Error::Recovery(RecoveryError::SourceDeleted));
            }
            if !self.collaboration_source_allowed(
                grant.agent,
                session.id,
                source.ordinal,
            ) {
                return Err(Error::PermissionDenied("来源当前不可见".into()));
            }
        }
        Ok(())
    }
}

impl ActorClient {
    pub(crate) async fn raw_history_read_range(
        &self,
        grant: HistoryReadGrant,
        start: usize,
        count: usize,
    ) -> Result<Vec<SourceEntry>> {
        self.wait_ready().await?;
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(Input::HistoryReadRange {
                grant,
                start,
                count,
                reply,
            })
            .await
            .map_err(|_| Error::Interrupted)?;
        receive.await.map_err(|_| Error::Interrupted)?
    }

    pub(crate) async fn raw_history_read(
        &self,
        request: HistoryReadCheck,
    ) -> Result<HistoryReadGrant> {
        self.wait_ready().await?;
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(Input::HistoryRead { request, reply })
            .await
            .map_err(|_| Error::Interrupted)?;
        receive.await.map_err(|_| Error::Interrupted)?
    }
}

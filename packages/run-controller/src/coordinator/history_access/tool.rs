//! Bind a historical result to one unambiguous original execution.
use super::*;
use magumu_session_api::history_access::{
    HistoryToolLookup, HistoryToolPresentation, HistoryToolPresentations,
    HistoryToolRecord, MAX_TOOL_PRESENTATION_SOURCES,
};
use magumu_session_api::{SourceCall, SourceEntry, SourcePart};

const CHANGED: Error = Error::Recovery(RecoveryError::SourceChanged);
const MISSING: Error = Error::Recovery(RecoveryError::MissingSource);

impl Engine {
    pub(crate) fn history_tool_record(
        &self,
        request: HistoryToolLookup,
    ) -> Result<Option<HistoryToolRecord>> {
        let grant = self.history_read_grant(&HistoryReadCheck {
            agent: request.grant.agent,
            expected: Some(request.grant),
            sources: vec![request.result.clone()],
        })?;
        let session = &self.snapshot.sessions[&grant.session];
        let (run, anchor) = result_anchor(session, &request.result)?;
        let anchor = anchor.clone();
        let owner = call_owner(session, &anchor)?;
        self.history_read_grant(&HistoryReadCheck {
            agent: grant.agent,
            expected: Some(grant.clone()),
            sources: vec![request.result, owner.clone()],
        })?;
        let call = bound_call(&self.snapshot, session, run, &owner, &anchor)?;
        select_execution(&self.snapshot, grant.agent, run, call).map(|record| {
            record.map(|execution| HistoryToolRecord { owner, execution })
        })
    }

    pub(crate) fn history_tool_presentations(
        &self,
        request: HistoryToolPresentations,
    ) -> Result<Vec<Option<HistoryToolPresentation>>> {
        if request.sources.len() > MAX_TOOL_PRESENTATION_SOURCES {
            return Err(Error::InvalidArguments(
                "too many tool presentation sources".into(),
            ));
        }
        let grant = self.history_read_grant(&HistoryReadCheck {
            agent: request.grant.agent,
            expected: Some(request.grant),
            sources: request.sources.clone(),
        })?;
        let session = &self.snapshot.sessions[&grant.session];
        request
            .sources
            .iter()
            .map(|result| {
                if result.reference.call.is_none() {
                    return Ok(None);
                }
                match self.tool_presentation(&grant, session, result) {
                    Ok(presentation) => Ok(presentation),
                    Err(Error::Recovery(
                        RecoveryError::MissingSource
                        | RecoveryError::SourceChanged,
                    )) => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .collect()
    }

    fn tool_presentation(
        &self,
        grant: &HistoryReadGrant,
        session: &Session,
        result: &SourceEntry,
    ) -> Result<Option<HistoryToolPresentation>> {
        let (run, anchor) = result_anchor(session, result)?;
        let owner = call_owner(session, anchor)?;
        self.history_read_grant(&HistoryReadCheck {
            agent: grant.agent,
            expected: Some(grant.clone()),
            sources: vec![owner.clone()],
        })?;
        let call = bound_call(&self.snapshot, session, run, &owner, anchor)?;
        Ok((call.name.len() <= 1024).then(|| HistoryToolPresentation {
            owner,
            run,
            name: call.name.clone(),
            arguments: preview_arguments(&call.arguments),
        }))
    }
}

fn bound_call<'a>(
    snapshot: &Snapshot,
    session: &'a Session,
    run: Id,
    owner: &SourceEntry,
    anchor: &SourceCall,
) -> Result<&'a ToolCall> {
    if snapshot.run_sessions.get(&run) != Some(&session.id) {
        return Err(CHANGED);
    }
    unique_call(session, run, owner.ordinal, anchor)
}

fn preview_arguments(arguments: &serde_json::Value) -> Option<String> {
    let mut budget = [0; 4096];
    let mut remaining = budget.as_mut_slice();
    serde_json::to_writer(&mut remaining, arguments).ok()?;
    let len = 4096 - remaining.len();
    String::from_utf8(budget[..len].to_vec()).ok()
}

fn result_anchor<'a>(
    session: &Session,
    result: &'a SourceEntry,
) -> Result<(Id, &'a SourceCall)> {
    let message = session.messages.get(result.ordinal).ok_or(MISSING)?;
    if message.role != "tool" || result.reference.part != SourcePart::Message {
        return Err(CHANGED);
    }
    let anchor = result.reference.call.as_ref().ok_or(MISSING)?;
    if message.call_id.as_ref() != Some(&anchor.provider_id)
        || anchor.owner >= result.reference.message
    {
        return Err(CHANGED);
    }
    Ok((message.run.ok_or(MISSING)?, anchor))
}

fn call_owner(session: &Session, anchor: &SourceCall) -> Result<SourceEntry> {
    let sources = &session.recovery.sources;
    let index = sources
        .binary_search_by_key(&anchor.owner, |entry| entry.reference.message)
        .map_err(|_| MISSING)?;
    Ok(sources[index].clone())
}

fn unique_call<'a>(
    session: &'a Session,
    run: Id,
    owner: usize,
    anchor: &SourceCall,
) -> Result<&'a ToolCall> {
    let message = session.messages.get(owner).ok_or(MISSING)?;
    let call = message.calls.get(anchor.slot).ok_or(CHANGED)?;
    if message.role != "assistant"
        || message.run != Some(run)
        || call.id != anchor.provider_id
    {
        return Err(CHANGED);
    }
    let ambiguous = session
        .messages
        .iter()
        .filter(|message| message.run == Some(run))
        .flat_map(|message| &message.calls)
        .filter(|candidate| candidate.id == anchor.provider_id)
        .nth(1)
        .is_some();
    if ambiguous {
        return Err(CHANGED);
    }
    Ok(call)
}

fn select_execution(
    snapshot: &Snapshot,
    agent: Id,
    run: Id,
    call: &ToolCall,
) -> Result<Option<ToolExecution>> {
    let mut matching = snapshot
        .tools
        .iter()
        .filter(|record| record.run == run && record.id == call.id);
    let Some(record) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some()
        || record.agent != agent
        || record.name != call.name
        || record.arguments != call.arguments
    {
        return Err(CHANGED);
    }
    if !matches!(
        record.state.as_str(),
        "completed" | "failed" | "cancelled" | "interrupted" | "denied"
    ) {
        return Ok(None);
    }
    Ok(Some(record.clone()))
}

impl ActorClient {
    pub(crate) async fn raw_history_tool_presentations(
        &self,
        request: HistoryToolPresentations,
    ) -> Result<Vec<Option<HistoryToolPresentation>>> {
        self.wait_ready().await?;
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(Input::HistoryToolPresentations { request, reply })
            .await
            .map_err(|_| Error::Interrupted)?;
        receive.await.map_err(|_| Error::Interrupted)?
    }

    pub(crate) async fn raw_history_tool(
        &self,
        request: HistoryToolLookup,
    ) -> Result<Option<HistoryToolRecord>> {
        self.wait_ready().await?;
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(Input::HistoryTool { request, reply })
            .await
            .map_err(|_| Error::Interrupted)?;
        receive.await.map_err(|_| Error::Interrupted)?
    }
}

#[cfg(test)]
mod tests {
    use super::preview_arguments;

    #[test]
    fn tool_arguments_are_capped_at_the_serialized_byte_budget() {
        let within = serde_json::json!("x".repeat(4094));
        assert_eq!(preview_arguments(&within).unwrap().len(), 4096);
        let oversized = serde_json::json!("界".repeat(1365));
        assert!(preview_arguments(&oversized).is_none());
    }
}

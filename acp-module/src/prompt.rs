//! Prompt 进入真实会话轮次；部分正文和工具状态来自协调器快照。
use crate::provider::{Peer, State};
use agent_client_protocol::{Error, Result, v1::schema::*};
use base64::Engine;
use magumu_orchestration::{Command, Id, InteractionKind, Snapshot, TaskState};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

pub(crate) async fn prompt(
    state: &State,
    request: PromptRequest,
    peer: Peer,
) -> Result<PromptResponse> {
    let mut text = String::new();
    let mut blocks = Vec::new();
    for block in request.prompt {
        match block {
            ContentBlock::Text(block) => text.push_str(&block.text),
            ContentBlock::Image(image) => {
                if blocks.len() >= magumu_orchestration::attachments::MAX_IMAGES
                {
                    return Err(Error::invalid_params());
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&image.data)
                    .map_err(|_| Error::invalid_params())?;
                let reference = state.bridge.image(bytes).await?;
                if reference.mime != image.mime_type {
                    return Err(Error::invalid_params());
                }
                blocks.push(magumu_orchestration::ContentBlock::Image {
                    image: reference,
                });
            }
            _ => return Err(Error::invalid_params()),
        }
        if text.len() > 2 * 1024 * 1024 {
            return Err(Error::invalid_params());
        }
    }
    let (agent, cancel) = {
        let mut sessions = state.sessions.lock().await;
        let session = sessions
            .get_mut(&request.session_id)
            .ok_or_else(Error::invalid_params)?;
        if session.busy {
            return Err(Error::invalid_request());
        }
        session.busy = true;
        session.cancel = CancellationToken::new();
        (session.agent, session.cancel.clone())
    };
    let result = execute(
        state,
        &request.session_id,
        agent,
        text,
        blocks,
        cancel,
        peer,
    )
    .await;
    if result.is_err() {
        state.bridge.cancel_current(agent).await?;
        let mut after = None;
        loop {
            let snapshot = state.bridge.snapshot(after).await?;
            after = Some(snapshot.sequence);
            if snapshot
                .agents
                .get(&agent)
                .is_none_or(|agent| agent.current.is_none())
            {
                break;
            }
        }
    }
    if let Some(session) =
        state.sessions.lock().await.get_mut(&request.session_id)
    {
        session.busy = false;
    }
    result
}

async fn execute(
    state: &State,
    session: &SessionId,
    agent: Id,
    text: String,
    blocks: Vec<magumu_orchestration::ContentBlock>,
    cancel: CancellationToken,
    peer: Peer,
) -> Result<PromptResponse> {
    let task = state
        .bridge
        .command(Command::SendMessage {
            agent,
            text,
            blocks,
        })
        .await?;
    let mut projection = Projection::default();
    let mut after = None;
    loop {
        let snapshot = state.bridge.snapshot(after).await?;
        after = Some(snapshot.sequence);
        projection.update(session, task, &snapshot, &peer)?;
        for interaction in
            snapshot.interactions.values().filter(|interaction| {
                interaction.task == task
                    && !interaction.expired
                    && interaction.answer.is_none()
            })
        {
            if !projection.answered.insert(interaction.id) {
                continue;
            }
            let answer = match &interaction.kind {
                InteractionKind::Approval { tool, arguments } => {
                    permission(
                        session,
                        interaction.id,
                        tool,
                        arguments,
                        &peer,
                        &cancel,
                    )
                    .await?
                }
                // Arbitrary user questions have no stable ACP v1 equivalent.
                InteractionKind::Question { .. } => {
                    cancel.cancel();
                    "deny".into()
                }
            };
            if !cancel.is_cancelled() {
                state
                    .bridge
                    .command(Command::Answer {
                        interaction: interaction.id,
                        answer,
                    })
                    .await?;
            }
        }
        let execution =
            snapshot.execution(task).ok_or_else(Error::internal_error)?;
        if matches!(
            execution.state,
            TaskState::AwaitingReview
                | TaskState::Completed
                | TaskState::Failed
                | TaskState::Cancelled
                | TaskState::Interrupted
        ) {
            state.bridge.durable().await?;
            return match execution.state {
                TaskState::AwaitingReview | TaskState::Completed => {
                    Ok(PromptResponse::new(StopReason::EndTurn))
                }
                TaskState::Cancelled => {
                    Ok(PromptResponse::new(StopReason::Cancelled))
                }
                _ => Err(Error::internal_error().data("Run failed")),
            };
        }
        if cancel.is_cancelled() {
            state.bridge.cancel_current(agent).await?;
        }
    }
}

#[derive(Default)]
struct Projection {
    text: usize,
    tools: BTreeMap<String, magumu_orchestration::ToolExecution>,
    answered: BTreeSet<Id>,
}

impl Projection {
    fn update(
        &mut self,
        session: &SessionId,
        task: Id,
        snapshot: &Snapshot,
        peer: &Peer,
    ) -> Result<()> {
        let Some(run) = snapshot
            .execution(task)
            .ok_or_else(Error::internal_error)?
            .attempts
            .last()
            .and_then(|id| snapshot.runs.get(id))
        else {
            return Ok(());
        };
        if run.text.len() > self.text {
            let text = run.text[self.text..].to_owned();
            self.text = run.text.len();
            notify(
                peer,
                session,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    ContentBlock::Text(TextContent::new(text)),
                )),
            )?;
        }
        for tool in snapshot.tools.iter().filter(|tool| tool.run == run.id) {
            if self.tools.get(&tool.id) == Some(tool) {
                continue;
            }
            let id = format!("{}:{}", tool.run, tool.id);
            let status = if tool.finished_ms.is_some() {
                if tool.error.is_some() {
                    ToolCallStatus::Failed
                } else {
                    ToolCallStatus::Completed
                }
            } else {
                ToolCallStatus::InProgress
            };
            let update = if self.tools.contains_key(&tool.id) {
                let mut fields = ToolCallUpdateFields::default();
                fields.status = Some(status);
                fields.raw_output = tool.output.clone();
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields))
            } else {
                SessionUpdate::ToolCall(
                    ToolCall::new(id, tool.name.clone())
                        .name(tool.name.clone())
                        .status(status)
                        .raw_input(tool.arguments.clone())
                        .raw_output(tool.output.clone()),
                )
            };
            notify(peer, session, update)?;
            self.tools.insert(tool.id.clone(), tool.clone());
        }
        Ok(())
    }
}

fn notify(
    peer: &Peer,
    session: &SessionId,
    update: SessionUpdate,
) -> Result<()> {
    peer.send_notification(SessionNotification::new(session.clone(), update))
}

async fn permission(
    session: &SessionId,
    id: Id,
    tool: &str,
    arguments: &serde_json::Value,
    peer: &Peer,
    cancel: &CancellationToken,
) -> Result<String> {
    let mut fields = ToolCallUpdateFields::default();
    fields.title = Some(tool.into());
    fields.raw_input = Some(arguments.clone());
    let request = RequestPermissionRequest::new(
        session.clone(),
        ToolCallUpdate::new(format!("approval-{id}"), fields),
        vec![
            PermissionOption::new(
                "allow",
                "允许本次",
                PermissionOptionKind::AllowOnce,
            ),
            PermissionOption::new(
                "deny",
                "拒绝",
                PermissionOptionKind::RejectOnce,
            ),
        ],
    );
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok("deny".into()),
        response = peer.send_request(request).block_task() => response?,
    };
    Ok(match response.outcome {
        RequestPermissionOutcome::Selected(selected)
            if selected.option_id == PermissionOptionId::new("allow") =>
        {
            "allow"
        }
        _ => "deny",
    }
    .into())
}

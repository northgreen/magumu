use crate::*;
use composition_compat::Data;
use magumu_agent::{content as c, model as m};

pub(crate) fn data(value: serde_json::Value) -> Result<Data> {
    Data::from_json(value).map_err(|error| Error::Protocol(error.to_string()))
}
pub(crate) fn request(value: &ModelRequest) -> Result<m::Request> {
    Ok(m::Request {
        id: value
            .audit
            .as_ref()
            .and_then(|audit| audit.request)
            .map_or_else(
                || format!("model-{}", crate::network_audit::next_request()),
                |id| id.to_string(),
            ),
        messages: value.messages.iter().map(message).collect::<Result<_>>()?,
        tools: value
            .tools
            .iter()
            .map(|tool| {
                Ok(m::ToolDefinition {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: data(tool.input.clone())?,
                })
            })
            .collect::<Result<_>>()?,
        thinking: match &value.thinking {
            None => m::Thinking::Adaptive,
            Some(magumu_knowledge::Thinking::Off) => m::Thinking::Off,
            Some(magumu_knowledge::Thinking::Minimal) => {
                m::Thinking::Level("minimal".into())
            }
            Some(magumu_knowledge::Thinking::Low) => {
                m::Thinking::Level("low".into())
            }
            Some(magumu_knowledge::Thinking::Medium) => {
                m::Thinking::Level("medium".into())
            }
            Some(magumu_knowledge::Thinking::High) => {
                m::Thinking::Level("high".into())
            }
        },
        output_limit: value.output_limit.map(|value| value as u64),
        cache_key: value.cache_key.clone(),
    })
}
pub(crate) fn counting(
    value: TokenInput,
) -> Result<magumu_model::service::CountingInput> {
    use magumu_model::service::CountingInput as Input;
    let (messages, tools, kind) = match value {
        TokenInput::Text(text) => return Ok(Input::Text(text)),
        TokenInput::Messages(messages) => (messages, vec![], 0),
        TokenInput::Tools(tools) => (vec![], tools, 1),
        TokenInput::Request { messages, tools } => (messages, tools, 2),
    };
    let request = request(&ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages,
        tools,
        output_limit: None,
    })?;
    Ok(match kind {
        0 => Input::Messages(request),
        1 => Input::Tools(request),
        _ => Input::Request(request),
    })
}
fn block(value: &ContentBlock) -> c::ContentBlock {
    match value {
        ContentBlock::Text { text } => c::ContentBlock::Text(text.clone()),
        ContentBlock::Image { image } => c::ContentBlock::Image(c::ImageRef {
            digest: image.digest.clone(),
            mime: image.mime.clone(),
            width: image.width,
            height: image.height,
            bytes: image.bytes,
            source: image.source.clone(),
        }),
    }
}
pub(super) fn message(value: &Message) -> Result<c::Message> {
    Ok(c::Message {
        role: value.role.clone(),
        text: if value.call_id.is_some() {
            String::new()
        } else {
            value.content.clone()
        },
        content: if value.call_id.is_some() {
            Vec::new()
        } else {
            value.blocks.iter().map(block).collect()
        },
        calls: value
            .calls
            .iter()
            .map(|call| {
                Ok(c::Call {
                    id: magumu_agent::InvocationId(call.id.clone()),
                    tool: call.name.clone(),
                    arguments: data(call.arguments.clone())?,
                })
            })
            .collect::<Result<_>>()?,
        replies: value
            .call_id
            .as_ref()
            .map(|id| c::ToolReply {
                invocation: magumu_agent::InvocationId(id.clone()),
                output: Ok(c::ToolOutput {
                    value: Data::String(value.content.clone()),
                    content: value.blocks.iter().map(block).collect(),
                }),
            })
            .into_iter()
            .collect(),
        finish: value.finish.as_ref().map(|finish| m::Finish {
            reason: match finish.reason {
                StopReason::Stop => m::StopReason::Stop,
                StopReason::ToolUse => m::StopReason::ToolUse,
                StopReason::Length => m::StopReason::Length,
                StopReason::ContentFilter => m::StopReason::ContentFilter,
                StopReason::Error => m::StopReason::Error,
                StopReason::Aborted => m::StopReason::Aborted,
            },
            raw_reason: finish.raw_reason.clone(),
        }),
        replay: value
            .replay
            .as_ref()
            .map(|replay| -> Result<m::Replay> {
                Ok(m::Replay {
                    domain: replay.domain.clone(),
                    value: data(serde_json::json!({
                        "domain": replay.domain,
                        "items": replay.items,
                        "summary": replay.summary,
                    }))?,
                })
            })
            .transpose()?,
    })
}

pub(crate) fn event(value: m::ModelEvent) -> Result<ModelEvent> {
    Ok(match value {
        m::ModelEvent::Delta(text) => ModelEvent::Text(text),
        m::ModelEvent::Content(c::ContentBlock::Text(text)) => {
            ModelEvent::Text(text)
        }
        m::ModelEvent::Content(_) => {
            return Err(Error::InvalidOutput(
                "旧模型事件契约无法承载供应商内容块".into(),
            ));
        }
        m::ModelEvent::Call(call) => ModelEvent::Call(ToolCall {
            id: call.id.0,
            name: call.tool,
            arguments: call
                .arguments
                .into_json()
                .map_err(|error| Error::Protocol(error.to_string()))?,
        }),
        m::ModelEvent::Usage(usage) => ModelEvent::UsageDetails(ModelUsage {
            input: usage.input,
            output: usage.output,
            cache_read: usage.cache_read,
            cache_write: usage.cache_write,
            reasoning: usage.reasoning,
        }),
        m::ModelEvent::Finish(finish) => ModelEvent::End(ModelFinish {
            reason: match finish.reason {
                m::StopReason::Stop => StopReason::Stop,
                m::StopReason::ToolUse => StopReason::ToolUse,
                m::StopReason::Length => StopReason::Length,
                m::StopReason::ContentFilter => StopReason::ContentFilter,
                m::StopReason::Error => StopReason::Error,
                m::StopReason::Aborted => StopReason::Aborted,
            },
            raw_reason: finish.raw_reason,
        }),
        m::ModelEvent::Replay(replay) => {
            let replay_domain = replay.domain.clone();
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Body {
                domain: String,
                items: Vec<serde_json::Value>,
                summary: Vec<String>,
            }
            let body: Body = serde_json::from_value(
                replay
                    .value
                    .into_json()
                    .map_err(|error| Error::Protocol(error.to_string()))?,
            )?;
            let replay = ModelReplay {
                domain: body.domain,
                items: body.items,
                summary: body.summary,
            };
            replay.validate(&replay_domain)?;
            ModelEvent::Replay(replay)
        }
    })
}

pub(crate) fn audit(
    value: crate::network_audit::Correlation,
) -> magumu_model::AuditLink {
    let subject = value.subject.map(|subject| {
        let (tag, id) = match subject {
            ExecutionSubject::ConversationTurn(id) => ("ConversationTurn", id),
            ExecutionSubject::Task(id) => ("Task", id),
            ExecutionSubject::Subagent(id) => ("Subagent", id),
        };
        magumu_model::TaggedId {
            tag: tag.into(),
            id: id.to_string(),
        }
    });
    magumu_model::AuditLink {
        subject,
        project: value.project,
        agent: value.agent,
        task: value.task,
        run: value.run,
        session: value.session,
        request: value.request,
        attempt: value.attempt,
    }
}

pub(crate) fn neutral_event(
    value: ModelEvent,
    calls: &std::cell::Cell<bool>,
) -> Result<m::ModelEvent> {
    Ok(match value {
        ModelEvent::Text(value) => m::ModelEvent::Delta(value),
        ModelEvent::Call(value) => {
            calls.set(true);
            m::ModelEvent::Call(c::Call {
                id: magumu_agent::InvocationId(value.id),
                tool: value.name,
                arguments: data(value.arguments)?,
            })
        }
        ModelEvent::Usage { input, output } => m::ModelEvent::Usage(m::Usage {
            input,
            output,
            ..Default::default()
        }),
        ModelEvent::UsageDetails(value) => m::ModelEvent::Usage(m::Usage {
            input: value.input,
            output: value.output,
            cache_read: value.cache_read,
            cache_write: value.cache_write,
            reasoning: value.reasoning,
        }),
        ModelEvent::Replay(value) => m::ModelEvent::Replay(m::Replay {
            domain: value.domain.clone(),
            value: data(serde_json::json!({ "domain": value.domain,
                    "items": value.items, "summary": value.summary }))?,
        }),
        ModelEvent::Finished => m::ModelEvent::Finish(if calls.get() {
            m::Finish::tool_use()
        } else {
            m::Finish::stop()
        }),
        ModelEvent::End(value) => m::ModelEvent::Finish(m::Finish {
            reason: match value.reason {
                StopReason::Stop => m::StopReason::Stop,
                StopReason::Length => m::StopReason::Length,
                StopReason::ToolUse => m::StopReason::ToolUse,
                StopReason::ContentFilter => m::StopReason::ContentFilter,
                StopReason::Error => m::StopReason::Error,
                StopReason::Aborted => m::StopReason::Aborted,
            },
            raw_reason: value.raw_reason,
        }),
    })
}

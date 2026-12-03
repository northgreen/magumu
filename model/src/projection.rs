//! HTTP边缘的私有编码投影；公开契约始终使用内核DTO。
use crate::settings::ThinkingMetadata;
use crate::transport::ReplayState;
use crate::{Error, Result};
use composition_compat::{Data, LocalFuture};
use magumu_agent::{content, model};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub(crate) struct Function {
    pub name: String,
    pub description: String,
    pub input: Value,
}
#[derive(Clone, Debug)]
pub(crate) struct FunctionCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}
#[derive(Clone, Debug)]
pub(crate) enum Part {
    Text { text: String },
    Image { image: content::ImageRef },
}
#[derive(Clone, Debug)]
pub(crate) struct InputMessage {
    pub role: String,
    pub content: String,
    pub blocks: Vec<Part>,
    pub calls: Vec<FunctionCall>,
    pub call_id: Option<String>,
    pub replay: Option<ReplayState>,
}
impl InputMessage {
    #[cfg(test)]
    pub(crate) fn text(role: &str, text: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: text.into(),
            blocks: Vec::new(),
            calls: Vec::new(),
            call_id: None,
            replay: None,
        }
    }
    fn from_core(message: &content::Message) -> Result<Self> {
        let calls = message
            .calls
            .iter()
            .map(|call| {
                Ok(FunctionCall {
                    id: call.id.0.clone(),
                    name: call.tool.clone(),
                    arguments: call
                        .arguments
                        .clone()
                        .into_json()
                        .map_err(bridge)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let replay = message
            .replay
            .as_ref()
            .map(|state| -> Result<ReplayState> {
                let value = state.value.clone().into_json().map_err(bridge)?;
                let replay: ReplayState = serde_json::from_value(value)?;
                replay.validate(&state.domain)?;
                Ok(replay)
            })
            .transpose()?;
        Ok(Self {
            role: message.role.clone(),
            content: message.text.clone(),
            blocks: parts(&message.content)?,
            calls,
            call_id: None,
            replay,
        })
    }
}
fn parts(blocks: &[content::ContentBlock]) -> Result<Vec<Part>> {
    blocks
        .iter()
        .map(|block| {
            Ok(match block {
                content::ContentBlock::Text(text) => {
                    Part::Text { text: text.clone() }
                }
                content::ContentBlock::Image(image) => Part::Image {
                    image: image.clone(),
                },
                content::ContentBlock::Reasoning(_)
                | content::ContentBlock::Data(_) => {
                    return Err(Error::Protocol(
                        "HTTP输入需要明确的文本、图片或原域重放状态".into(),
                    ));
                }
            })
        })
        .collect()
}
fn reply(reply: &content::ToolReply) -> Result<InputMessage> {
    let (value, blocks) = match &reply.output {
        Ok(output) => (
            output.value.clone().into_json().map_err(bridge)?,
            parts(&output.content)?,
        ),
        Err(error) => (
            serde_json::json!({
                "error": {
                    "domain": error.domain,
                    "code": error.code,
                    "message": error.message,
                    "payload": error.payload.as_ref().clone().into_json()
                        .map_err(bridge)?,
                }
            }),
            Vec::new(),
        ),
    };
    Ok(InputMessage {
        role: "tool".into(),
        content: match value {
            Value::String(text) => text,
            value => value.to_string(),
        },
        blocks,
        calls: Vec::new(),
        call_id: Some(reply.invocation.0.clone()),
        replay: None,
    })
}
#[derive(Clone)]
pub(crate) struct PreparedInput {
    pub audit: Option<crate::AuditLink>,
    pub thinking: Option<ThinkingMetadata>,
    pub cache_key: Option<String>,
    pub messages: Vec<InputMessage>,
    pub tools: Vec<Function>,
    pub output_limit: Option<u64>,
}
impl PreparedInput {
    pub(crate) fn from_core(request: &model::Request) -> Result<Self> {
        let mut messages = Vec::new();
        for message in &request.messages {
            if message.replies.is_empty()
                || !message.text.is_empty()
                || !message.calls.is_empty()
                || !message.content.is_empty()
                || message.replay.is_some()
            {
                messages.push(InputMessage::from_core(message)?);
            }
            for tool_reply in &message.replies {
                messages.push(reply(tool_reply)?);
            }
        }
        let tools = request
            .tools
            .iter()
            .map(|tool| {
                Ok(Function {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input: tool
                        .input_schema
                        .clone()
                        .into_json()
                        .map_err(bridge)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            audit: None,
            thinking: ThinkingMetadata::from_core(&request.thinking)?,
            cache_key: request.cache_key.clone(),
            messages,
            tools,
            output_limit: request.output_limit,
        })
    }
}
pub(crate) fn bridge(_: composition_compat::Error) -> Error {
    Error::Protocol("模型受管能力调用失败".into())
}
pub(crate) use model::StopReason as StreamStop;
#[derive(Clone, Debug)]
pub(crate) struct StreamFinish {
    pub reason: StreamStop,
    pub raw_reason: Option<String>,
}
impl StreamFinish {
    pub(crate) fn error(&self) -> Option<Error> {
        match self.reason {
            StreamStop::Stop | StreamStop::ToolUse => None,
            StreamStop::Aborted => Some(Error::Cancelled),
            _ => Some(Error::ModelIncomplete {
                reason: match self.reason {
                    StreamStop::Length => "length：达到输出长度上限",
                    StreamStop::ContentFilter => "content_filter：内容过滤",
                    _ => "error：供应商异常结束",
                }
                .into(),
            }),
        }
    }
    pub(crate) fn into_core(self) -> model::Finish {
        model::Finish {
            reason: self.reason,
            raw_reason: self
                .raw_reason
                .map(|value| value.chars().take(128).collect()),
        }
    }
}
#[derive(Clone, Debug)]
pub(crate) enum StreamEvent {
    Replay(ReplayState),
    UsageDetails(crate::ModelUsage),
    Text(String),
    Call(FunctionCall),
    Finished,
    End(StreamFinish),
}
impl StreamEvent {
    /// 完成信号由泵在排空调用之后统一发布。
    pub(crate) fn into_core(self) -> Result<Option<model::ModelEvent>> {
        Ok(Some(match self {
            Self::Text(text) => model::ModelEvent::Delta(text),
            Self::Call(call) => model::ModelEvent::Call(content::Call {
                id: magumu_agent::InvocationId(call.id),
                tool: call.name,
                arguments: Data::from_json(call.arguments).map_err(bridge)?,
            }),
            Self::Replay(state) => {
                state.validate(&state.domain)?;
                model::ModelEvent::Replay(model::Replay {
                    domain: state.domain.clone(),
                    value: Data::from_json(serde_json::to_value(state)?)
                        .map_err(bridge)?,
                })
            }
            Self::UsageDetails(usage) => {
                usage.validate()?;
                model::ModelEvent::Usage(model::Usage {
                    input: usage.input,
                    output: usage.output,
                    cache_read: usage.cache_read,
                    cache_write: usage.cache_write,
                    reasoning: usage.reasoning,
                })
            }
            Self::End(_) | Self::Finished => return Ok(None),
        }))
    }
}
#[derive(Clone)]
pub(crate) enum TokenInput {
    Text(String),
    Messages(Vec<InputMessage>),
    Tools(Vec<Function>),
    Request {
        messages: Vec<InputMessage>,
        tools: Vec<Function>,
    },
}
pub(crate) trait Transport {
    fn generate(
        &self,
        input: PreparedInput,
        events: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>>;
    fn token_input(
        &self,
        input: &TokenInput,
    ) -> Result<crate::transport::token_estimate::Input> {
        crate::transport::token_estimate::Input::portable(input)
    }
}

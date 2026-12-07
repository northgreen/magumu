//! 将冻结消息按字段投影到模型中立计数能力。
use crate::*;
use composition_compat::Data;
use magumu_agent::{content as c, model as m};
use magumu_model::calculation::{CountingInput, Snapshot};

/// 生成离线计数快照，保留消息、工具、图片及续写字段。
pub fn snapshot(input: &TokenInput) -> Result<Snapshot> {
    magumu_model::calculation::input(neutral(input)?)
        .map_err(|error| Error::Protocol(error.to_string()))
}

/// 供宿主 core 校准查询复用的类型化计数输入。
pub fn neutral(input: &TokenInput) -> Result<CountingInput> {
    if let TokenInput::Text(text) = input {
        return Ok(CountingInput::Text(text.clone()));
    }
    let (messages, tools) = match input {
        TokenInput::Messages(messages) => (messages.as_slice(), &[][..]),
        TokenInput::Tools(tools) => (&[][..], tools.as_slice()),
        TokenInput::Request { messages, tools } => {
            (messages.as_slice(), tools.as_slice())
        }
        TokenInput::Text(_) => unreachable!(),
    };
    let request = m::Request {
        id: "context-counting".into(),
        messages: messages.iter().map(message).collect::<Result<_>>()?,
        tools: tools
            .iter()
            .map(|tool| {
                Ok(m::ToolDefinition {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: data(tool.input.clone())?,
                })
            })
            .collect::<Result<_>>()?,
        thinking: m::Thinking::Adaptive,
        output_limit: None,
        cache_key: None,
    };
    Ok(match input {
        TokenInput::Messages(_) => CountingInput::Messages(request),
        TokenInput::Tools(_) => CountingInput::Tools(request),
        _ => CountingInput::Request(request),
    })
}

fn data(value: serde_json::Value) -> Result<Data> {
    Data::from_json(value).map_err(|error| Error::Protocol(error.to_string()))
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

fn message(value: &Message) -> Result<c::Message> {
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
        finish: None,
        replay: value.replay.as_ref().map(replay).transpose()?,
    })
}

fn replay(value: &magumu_session_api::ModelReplay) -> Result<m::Replay> {
    let body = Data::Map(
        [
            ("domain".into(), Data::String(value.domain.clone())),
            (
                "items".into(),
                Data::List(
                    value
                        .items
                        .iter()
                        .cloned()
                        .map(data)
                        .collect::<Result<_>>()?,
                ),
            ),
            (
                "summary".into(),
                Data::List(
                    value.summary.iter().cloned().map(Data::String).collect(),
                ),
            ),
        ]
        .into_iter()
        .collect(),
    );
    Ok(m::Replay {
        domain: value.domain.clone(),
        value: body,
    })
}

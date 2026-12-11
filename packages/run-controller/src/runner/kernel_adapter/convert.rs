//! 旧业务记录与中立DTO的穷尽转换；历史时间/Run由Actor持有。
use crate::*;
use composition_compat::Data;
use magumu_agent::{content as k, model as m};

pub(in crate::runner::worker) fn bridge(
    error: composition_compat::Error,
) -> Error {
    Error::Protocol(format!("内核受管调用失败：{error}"))
}
pub(super) fn data(value: serde_json::Value) -> Result<Data> {
    Data::from_json(value).map_err(bridge)
}
pub(super) fn json(value: Data) -> Result<serde_json::Value> {
    value.into_json().map_err(bridge)
}
pub(super) fn call(value: &ToolCall) -> Result<k::Call> {
    Ok(k::Call {
        id: magumu_agent::InvocationId(value.id.clone()),
        tool: value.name.clone(),
        arguments: data(value.arguments.clone())?,
    })
}
pub(super) fn old_call(value: &k::Call) -> Result<ToolCall> {
    Ok(ToolCall {
        id: value.id.0.clone(),
        name: value.tool.clone(),
        arguments: json(value.arguments.clone())?,
    })
}
pub(super) fn block(value: &ContentBlock) -> k::ContentBlock {
    match value {
        ContentBlock::Text { text } => k::ContentBlock::Text(text.clone()),
        ContentBlock::Image { image } => k::ContentBlock::Image(k::ImageRef {
            digest: image.digest.clone(),
            mime: image.mime.clone(),
            width: image.width,
            height: image.height,
            bytes: image.bytes,
            source: image.source.clone(),
        }),
    }
}
pub(super) fn old_block(value: k::ContentBlock) -> Result<ContentBlock> {
    match value {
        k::ContentBlock::Text(text) => Ok(ContentBlock::Text { text }),
        k::ContentBlock::Image(image) => Ok(ContentBlock::Image {
            image: ImageRef {
                digest: image.digest,
                mime: image.mime,
                width: image.width,
                height: image.height,
                bytes: image.bytes,
                source: image.source,
            },
        }),
        k::ContentBlock::Reasoning(_) | k::ContentBlock::Data(_) => {
            Err(Error::Protocol("旧业务内容契约无法承载该内容块".into()))
        }
    }
}
pub(super) fn output(value: ToolOutput) -> Result<k::ToolOutput> {
    Ok(k::ToolOutput {
        value: data(value.value)?,
        content: value.content.iter().map(block).collect(),
    })
}
pub(super) fn old_output(value: k::ToolOutput) -> Result<ToolOutput> {
    Ok(ToolOutput {
        value: json(value.value)?,
        content: value
            .content
            .into_iter()
            .map(old_block)
            .collect::<Result<_>>()?,
    })
}
pub(super) fn finish(value: &ModelFinish) -> m::Finish {
    m::Finish {
        reason: match value.reason {
            StopReason::Stop => m::StopReason::Stop,
            StopReason::ToolUse => m::StopReason::ToolUse,
            StopReason::Length => m::StopReason::Length,
            StopReason::ContentFilter => m::StopReason::ContentFilter,
            StopReason::Error => m::StopReason::Error,
            StopReason::Aborted => m::StopReason::Aborted,
        },
        raw_reason: value.raw_reason.clone(),
    }
}
pub(super) fn old_finish(value: &m::Finish) -> ModelFinish {
    ModelFinish {
        reason: match value.reason {
            m::StopReason::Stop => StopReason::Stop,
            m::StopReason::ToolUse => StopReason::ToolUse,
            m::StopReason::Length => StopReason::Length,
            m::StopReason::ContentFilter => StopReason::ContentFilter,
            m::StopReason::Error => StopReason::Error,
            m::StopReason::Aborted => StopReason::Aborted,
        },
        raw_reason: value.raw_reason.clone(),
    }
}
pub(super) fn replay(value: &ModelReplay) -> Result<m::Replay> {
    Ok(m::Replay {
        domain: value.domain.clone(),
        value: data(serde_json::json!({
            "domain": value.domain,
            "items": value.items,
            "summary": value.summary,
        }))?,
    })
}
pub(super) fn old_replay(value: &m::Replay) -> Result<ModelReplay> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        domain: String,
        items: Vec<serde_json::Value>,
        summary: Vec<String>,
    }
    let body: Body = serde_json::from_value(json(value.value.clone())?)?;
    let replay = ModelReplay {
        domain: body.domain,
        items: body.items,
        summary: body.summary,
    };
    replay.validate(&value.domain)?;
    Ok(replay)
}
pub(super) fn message(value: &Message) -> Result<k::Message> {
    Ok(k::Message {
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
        calls: value.calls.iter().map(call).collect::<Result<_>>()?,
        // 旧tool正文已含完整可移植回执；call_id显式保存在reply身份。
        replies: value
            .call_id
            .as_ref()
            .map(|id| k::ToolReply {
                invocation: magumu_agent::InvocationId(id.clone()),
                output: Ok(k::ToolOutput {
                    value: Data::String(value.content.clone()),
                    content: value.blocks.iter().map(block).collect(),
                }),
            })
            .into_iter()
            .collect(),
        finish: value.finish.as_ref().map(finish),
        replay: value.replay.as_ref().map(replay).transpose()?,
    })
}
pub(super) fn definition(value: &ToolSpec) -> Result<m::ToolDefinition> {
    Ok(m::ToolDefinition {
        name: value.name.clone(),
        description: value.description.clone(),
        input_schema: data(value.input.clone())?,
    })
}
pub(super) fn request(id: String, value: &ModelRequest) -> Result<m::Request> {
    use magumu_knowledge::Thinking;
    let tools = magumu_tools_provider::object::project(&value.tools);
    Ok(m::Request {
        id,
        messages: value.messages.iter().map(message).collect::<Result<_>>()?,
        tools: tools.iter().map(definition).collect::<Result<_>>()?,
        thinking: match &value.thinking {
            None => m::Thinking::Adaptive,
            Some(Thinking::Off) => m::Thinking::Off,
            Some(Thinking::Minimal) => m::Thinking::Level("minimal".into()),
            Some(Thinking::Low) => m::Thinking::Level("low".into()),
            Some(Thinking::Medium) => m::Thinking::Level("medium".into()),
            Some(Thinking::High) => m::Thinking::Level("high".into()),
        },
        output_limit: value.output_limit.map(|limit| limit as u64),
        cache_key: value.cache_key.clone(),
    })
}
pub(super) fn usage(value: &ModelUsage) -> m::Usage {
    m::Usage {
        input: value.input,
        output: value.output,
        cache_read: value.cache_read,
        cache_write: value.cache_write,
        reasoning: value.reasoning,
    }
}

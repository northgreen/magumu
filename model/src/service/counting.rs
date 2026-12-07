//! 结构化计数沿相同HTTP投影；计数方法保持离线。
use super::*;
use crate::projection::{PreparedInput, TokenInput};
use magumu_agent::model::Request;

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "model.counting_input", version = 1)]
/// 中立 token 计数输入，区分正文、消息、工具及完整请求的协议投影。
pub enum CountingInput {
    /// 仅计算给定文本。
    Text(String),
    /// 仅计算请求中的消息投影。
    Messages(Request),
    /// 仅计算请求中的工具定义投影。
    Tools(Request),
    /// 计算完整请求，复用模型估算及图片计数路径。
    Request(Request),
}
pub(super) fn count(
    catalog: &Catalog,
    model: &str,
    input: CountingInput,
) -> Result<u64> {
    let entry = catalog.entries.get(model).ok_or(Error::NoAvailableModel)?;
    let input = match input {
        CountingInput::Text(text) => TokenInput::Text(text),
        CountingInput::Messages(request) => {
            TokenInput::Messages(PreparedInput::from_core(&request)?.messages)
        }
        CountingInput::Tools(request) => {
            TokenInput::Tools(PreparedInput::from_core(&request)?.tools)
        }
        CountingInput::Request(request) => {
            return entry.estimate(&request);
        }
    };
    let count = entry.protocol.transport().token_input(&input)?;
    Ok(entry
        .calibration
        .lock()
        .expect("模型校准锁")
        .estimate(&count) as u64)
}
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "model.token_weights", version = 1)]
/// 供外围分配输入用量的纯权重，顺序对应请求中的消息与工具。
/// 权重来自本地协议投影，并非供应商实际 token 用量。
pub struct TokenWeights {
    /// 各条消息的相对计数权重，与消息输入顺序一致。
    pub messages: Vec<u64>,
    /// 各个工具定义的相对计数权重，与工具输入顺序一致。
    pub tools: Vec<u64>,
}
pub(crate) fn weights(request: &Request) -> Result<TokenWeights> {
    let input = PreparedInput::from_core(request)?;
    Ok(TokenWeights {
        messages: input
            .messages
            .iter()
            .map(|message| {
                crate::transport::token_estimate::message_weight(message) as u64
            })
            .collect(),
        tools: input
            .tools
            .iter()
            .map(|tool| {
                crate::transport::token_estimate::tool_weight(tool) as u64
            })
            .collect(),
    })
}

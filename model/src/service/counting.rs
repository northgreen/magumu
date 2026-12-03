//! 结构化计数沿相同HTTP投影；计数方法保持离线。
use super::*;
use crate::projection::{PreparedInput, TokenInput};
use magumu_agent::model::Request;

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "model.counting_input", version = 1)]
pub enum CountingInput {
    Text(String),
    Messages(Request),
    Tools(Request),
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
    Ok(entry.calibration.borrow().estimate(&count) as u64)
}
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "model.token_weights", version = 1)]
pub struct TokenWeights {
    pub messages: Vec<u64>,
    pub tools: Vec<u64>,
}
pub(super) fn weights(request: &Request) -> Result<TokenWeights> {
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

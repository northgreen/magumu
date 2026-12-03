//! Synchronous model calculations over neutral request DTOs.
mod calibration;
use crate::Result;
use crate::projection::{PreparedInput, TokenInput};
pub use crate::service::{CountingInput, TokenWeights};
pub use crate::transport::token_estimate::{Input as Snapshot, text_tokens};
pub use calibration::{Calibration, Sample};

/// Freeze the portable counting projection without opening a transport.
pub fn input(input: CountingInput) -> Result<Snapshot> {
    let input = match input {
        CountingInput::Text(text) => TokenInput::Text(text),
        CountingInput::Messages(request) => {
            TokenInput::Messages(PreparedInput::from_core(&request)?.messages)
        }
        CountingInput::Tools(request) => {
            TokenInput::Tools(PreparedInput::from_core(&request)?.tools)
        }
        CountingInput::Request(request) => {
            let input = PreparedInput::from_core(&request)?;
            TokenInput::Request {
                messages: input.messages,
                tools: input.tools,
            }
        }
    };
    Snapshot::portable(&input)
}

/// Message and tool attribution uses the same portable projection.
pub fn weights(request: &magumu_agent::model::Request) -> Result<TokenWeights> {
    crate::service::counting::weights(request)
}

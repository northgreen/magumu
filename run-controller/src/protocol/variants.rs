use super::*;
use crate::components::adapter::TokenCounting;
wire_enum!(token_counting, TokenCounting, "agent.token_counting",
    units [Conservative, Exact], tuples [], records []);
wire_enum!(token_input, TokenInput, "agent.token_input", version = 2,
    units [], tuples [Text(text: String), Messages(messages: Vec<Message>),
        Tools(tools: Vec<ToolSpec>)],
    records [Request { messages: Vec<Message>, tools: Vec<ToolSpec> }]);

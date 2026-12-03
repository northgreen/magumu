//! 内容只描述消息本身，业务时间与运行关联由外围持有。
use crate::execution::{CallResult, InvocationId};
use crate::model::{Finish, Replay};
use composition_compat::{ComponentValue, Data, PortableValue};

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.image_ref", version = 1)]
pub struct ImageRef {
    /// 小写 SHA-256 内容地址；读取通过另外授予的受管能力完成。
    pub digest: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    /// 展示标签，保持纯数据语义，不能作为文件读取授权。
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.content_block", version = 1)]
pub enum ContentBlock {
    Text(String),
    Image(ImageRef),
    Reasoning(String),
    Data(Data),
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.call", version = 1)]
pub struct Call {
    pub id: InvocationId,
    pub tool: String,
    pub arguments: Data,
}

/// 工具的机器值和展示内容独立保存。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_output", version = 1)]
pub struct ToolOutput {
    pub value: Data,
    pub content: Vec<ContentBlock>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_reply", version = 1)]
pub struct ToolReply {
    pub invocation: InvocationId,
    pub output: CallResult<ToolOutput>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.message", version = 1)]
pub struct Message {
    pub role: String,
    pub text: String,
    pub content: Vec<ContentBlock>,
    pub calls: Vec<Call>,
    pub replies: Vec<ToolReply>,
    pub finish: Option<Finish>,
    pub replay: Option<Replay>,
}
impl Message {
    pub fn assistant() -> Self {
        Self {
            role: "assistant".into(),
            text: String::new(),
            content: Vec::new(),
            calls: Vec::new(),
            replies: Vec::new(),
            finish: None,
            replay: None,
        }
    }
}

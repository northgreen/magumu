//! 内容只描述消息本身，业务时间与运行关联由外围持有。
use crate::execution::{CallResult, InvocationId};
use crate::model::{Finish, Replay};
use composition_compat::{ComponentValue, Data, PortableValue};

/// 受管图片的内容地址与编码元数据；字节由附件读取能力提供。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.image_ref", version = 1)]
pub struct ImageRef {
    /// 小写 SHA-256 内容地址；读取通过另外授予的受管能力完成。
    pub digest: String,
    /// 图片编码的 MIME 类型，例如 `image/png`。
    pub mime: String,
    /// 图片宽度，单位为像素。
    pub width: u32,
    /// 图片高度，单位为像素。
    pub height: u32,
    /// 编码后的字节数；附件读取结果须与此值一致。
    pub bytes: u64,
    /// 展示标签，保持纯数据语义，不能作为文件读取授权。
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.content_block", version = 1)]
/// 消息或工具展示内容中的一个有类型片段。
pub enum ContentBlock {
    /// 面向阅读者的正文片段。
    Text(String),
    /// 通过内容地址引用的图片。
    Image(ImageRef),
    /// 与正文区分保存的模型推理片段。
    Reasoning(String),
    /// 保留结构的通用数据片段。
    Data(Data),
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.call", version = 1)]
/// 模型提出的完整工具调用，供工具绑定查找和回复配对。
pub struct Call {
    /// 调用身份；内核要求同一执行内跨轮保持唯一。
    pub id: InvocationId,
    /// 与本轮工具定义名称精确匹配的选择键。
    pub tool: String,
    /// 交由对应工具按输入 Schema 解释的结构化参数。
    pub arguments: Data,
}

/// 工具的机器值和展示内容独立保存。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_output", version = 1)]
pub struct ToolOutput {
    /// 供程序消费的结构化返回值。
    pub value: Data,
    /// 按展示顺序保存的内容块，与机器值各自拥有载荷。
    pub content: Vec<ContentBlock>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_reply", version = 1)]
/// 与一个已接受工具调用配对的成功结果或显式失败。
pub struct ToolReply {
    /// 原工具调用的身份，用于逐项配对。
    pub invocation: InvocationId,
    /// 已排空调用的输出，或准备、准入、执行阶段的失败。
    pub output: CallResult<ToolOutput>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.message", version = 1)]
/// 中立消息，分别保留正文、调用、回复和供应商续写信息。
pub struct Message {
    /// 消息角色标签，例如 `user`、`assistant` 或 `tool`。
    pub role: String,
    /// 调用者提供的文本，或模型文本增量按到达顺序拼接的正文。
    pub text: String,
    /// 与正文分别保存的有类型内容块，保留原始顺序。
    pub content: Vec<ContentBlock>,
    /// 助手提出的工具调用，顺序决定批次回复的配对顺序。
    pub calls: Vec<Call>,
    /// 工具消息携带的配对回复；展示内容保留在回复内部。
    pub replies: Vec<ToolReply>,
    /// 模型生成的明确结束原因；生成完成时必须存在。
    pub finish: Option<Finish>,
    /// 由匹配适配器解释的供应商续写信封。
    pub replay: Option<Replay>,
}
impl Message {
    /// 创建角色为 `assistant` 的空消息，供观察器收集生成结果。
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

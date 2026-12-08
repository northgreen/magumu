//! 完成事实与所有者签发的确认上界。
use crate::content::{Call, Message, ToolReply};
use crate::execution::{CallFailure, ExecutionId, Outcome};
use crate::model::{Request, Usage};
use composition_compat::Data;
use composition_compat::{ComponentValue, PortableValue};

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.sequence", version = 1)]
/// 事实所有者签发的序号，由签发代次、执行身份与正整数序位共同定位。
pub struct Sequence {
    /// 签发者的稳定代次；同一执行期间须保持一致且非空。
    pub owner_epoch: String,
    /// 此序号所属执行，确认时必须与当前执行匹配。
    pub execution: ExecutionId,
    /// 从 1 开始的事实序位，作为确认上界的计数单位。
    pub ordinal: u64,
}
impl Sequence {
    /// 存储失败携带具体签发序号，原领域 payload 保存在同一信封内。
    pub fn annotate(&self, mut error: CallFailure) -> CallFailure {
        if error.kind != crate::execution::FailureKind::Storage {
            return error;
        }
        if matches!(error.payload.as_ref(), Data::Map(fields)
            if fields.contains_key("failed_sequence"))
        {
            return error;
        }
        let sequence = Data::Map(std::collections::BTreeMap::from([
            ("owner_epoch".into(), Data::String(self.owner_epoch.clone())),
            ("execution".into(), Data::String(self.execution.0.clone())),
            ("ordinal".into(), Data::Unsigned(self.ordinal)),
        ]));
        error.payload =
            Box::new(Data::Map(std::collections::BTreeMap::from([
                ("failed_sequence".into(), sequence),
                ("provider_payload".into(), *error.payload),
            ])));
        error
    }
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.receipt", version = 1)]
/// 事实所有者签发的确认回执，覆盖同一代次和执行内的序号前缀。
pub struct Receipt {
    /// 已确认序号的包含式上界，须覆盖本次请求确认的序号。
    pub confirmed: Sequence,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.model_completed", version = 1)]
/// 模型调用及其观察 Scope 排空后保留的结果，失败时仍保存部分内容。
pub struct ModelCompleted {
    /// 已收集的助手消息，包含部分正文、调用候选及可用终态。
    pub message: Message,
    /// 最后一次通过校验的累计 token 用量快照。
    pub usage: Usage,
    /// 生成、观察或协议校验失败；存在时阻止候选工具执行。
    pub failure: Option<CallFailure>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_batch_completed", version = 1)]
/// 工具批次的完整配对结果，准备或准入失败也保留对应回复。
pub struct ToolBatchCompleted {
    /// 模型提出的原序调用列表。
    pub calls: Vec<Call>,
    /// 与调用列表逐项同序配对的结果，含成功输出和显式失败。
    pub replies: Vec<ToolReply>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.fact_body", version = 1)]
/// 执行循环在副作用准入边界记录并确认的完成事实。
pub enum FactBody {
    /// 模型准入前已完成准备的请求。
    RequestPrepared(Request),
    /// 工具准入前已完成并排空的模型结果。
    ModelCompleted(Box<ModelCompleted>),
    /// 下一轮准备前形成的完整工具批次结果。
    ToolBatchCompleted(ToolBatchCompleted),
    /// 执行 Scope 关闭并排空后记录的最终状态。
    Drained(Outcome),
}
impl FactBody {
    pub(crate) fn kind(&self) -> u8 {
        match self {
            Self::RequestPrepared(_) => 0,
            Self::ModelCompleted(_) => 1,
            Self::ToolBatchCompleted(_) => 2,
            Self::Drained(_) => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.fact", version = 1)]
/// 归属于一次执行和一个零基轮次的事实记录。
pub struct Fact {
    /// 事实所属的稳定执行身份。
    pub execution: ExecutionId,
    /// 从 0 开始的轮次索引，与事实种类共同定位轮内记录。
    pub turn: u64,
    /// 此轮已完成的阶段或执行最终状态。
    pub body: FactBody,
}

/// 只携带已完成、已确认的上一轮结果。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.cursor", version = 1)]
pub struct Cursor {
    /// 本次轮次准备所属的稳定执行身份。
    pub execution: ExecutionId,
    /// 即将准备的零基轮次；首轮为 0。
    pub turn: u64,
    /// 上一轮已确认的模型结果；首轮为空。
    pub previous_model: Option<ModelCompleted>,
    /// 上一轮已确认的工具批次；没有工具调用时为空。
    pub previous_batch: Option<ToolBatchCompleted>,
    /// 覆盖已交付结果的事实确认上界；首轮尚无回执。
    pub confirmed: Option<Receipt>,
}

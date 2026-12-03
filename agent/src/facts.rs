//! 完成事实与所有者签发的确认上界。
use crate::content::{Call, Message, ToolReply};
use crate::execution::{CallFailure, ExecutionId, Outcome};
use crate::model::{Request, Usage};
use composition_compat::Data;
use composition_compat::{ComponentValue, PortableValue};

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.sequence", version = 1)]
pub struct Sequence {
    pub owner_epoch: String,
    pub execution: ExecutionId,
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
pub struct Receipt {
    pub confirmed: Sequence,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.model_completed", version = 1)]
pub struct ModelCompleted {
    pub message: Message,
    pub usage: Usage,
    pub failure: Option<CallFailure>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.tool_batch_completed", version = 1)]
pub struct ToolBatchCompleted {
    pub calls: Vec<Call>,
    pub replies: Vec<ToolReply>,
}

#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.fact_body", version = 1)]
pub enum FactBody {
    RequestPrepared(Request),
    ModelCompleted(Box<ModelCompleted>),
    ToolBatchCompleted(ToolBatchCompleted),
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
pub struct Fact {
    pub execution: ExecutionId,
    pub turn: u64,
    pub body: FactBody,
}

/// 只携带已完成、已确认的上一轮结果。
#[derive(Clone, Debug, PartialEq, ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.cursor", version = 1)]
pub struct Cursor {
    pub execution: ExecutionId,
    pub turn: u64,
    pub previous_model: Option<ModelCompleted>,
    pub previous_batch: Option<ToolBatchCompleted>,
    pub confirmed: Option<Receipt>,
}

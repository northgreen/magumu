//! 宿主冻结的指令来源与清单。
use composition_compat::ComponentValue;
/// 宿主指令发现的工作区与活动目录范围，不由任务正文推导
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.instruction_scope", version = 1)]
pub struct InstructionScope {
    /// 可信工作区根
    pub workspace: crate::protocol::PathValue,
    /// 当前活动目录，用于项目规则层级
    pub active: crate::protocol::PathValue,
}
/// 同一冻结快照中的指令来源观测，不是可读取任意文件的能力
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_source", version = 1)]
pub struct InstructionSource {
    /// 展示路径，不作为可逆文件句柄或授权身份使用。
    pub path: String,
    /// 可选的规范化展示路径，不作为授权根
    pub canonical_path: Option<String>,
    /// global/project/append 等组装范围标签
    pub scope: String,
    /// 宿主读取/信任检查状态
    pub status: String,
    /// 冻结正文摘要值
    pub digest: String,
    /// 来源字节数
    pub bytes: u64,
}
/// 与来源观测同时冻结的指令正文片段
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_section", version = 1)]
pub struct InstructionSection {
    /// 本片段对应的来源元数据
    pub source: InstructionSource,
    /// 可信规则正文，不混入任务或工具数据
    pub text: String,
}
/// 宿主发布的不可变指令代次，正文与清单必须共同冻结
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_snapshot", version = 1)]
pub struct InstructionSnapshot {
    /// 热重载发布代次
    pub generation: u64,
    /// 整个快照的摘要值
    pub digest: String,
    /// 可用的可信正文片段
    pub sections: Vec<InstructionSection>,
    /// 包含不可用来源状态的完整清单
    pub sources: Vec<InstructionSource>,
}
/// 不含指令正文的来源查询/请求记录值
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_inventory", version = 1)]
pub struct InstructionInventory {
    /// 冻结发布代次
    pub generation: u64,
    /// 冻结快照摘要值
    pub digest: String,
    /// 同代次来源列表
    pub sources: Vec<InstructionSource>,
}

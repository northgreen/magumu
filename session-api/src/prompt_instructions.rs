//! 请求指令层的冻结数据。
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 调用方传入已校验的不可变正文，来源只用于审计，不构成能力授予。
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "agent.prompt_instruction_section", version = 1)]
pub struct InstructionSection {
    /// 审计来源标签，不是授权凭据
    pub source: String,
    /// 来源正文摘要值
    pub digest: String,
    /// 已冻结的可信指令正文
    pub text: String,
}

/// 固定宿主→模型→全局→浅到深项目→角色→APPEND；task/mail/history独立存放。
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "agent.prompt_instructions", version = 3)]
pub struct PromptInstructions {
    /// 所有片段共同冻结的发布代次
    pub generation: u64,
    /// 最高优先级宿主协议
    pub host: Vec<InstructionSection>,
    /// 按真实远端身份选择的稳定模型层。
    #[serde(default)]
    pub model: Vec<InstructionSection>,
    /// 实时数据只进入请求尾部，排除在稳定正文和来源摘要之外。
    #[serde(default)]
    pub runtime: Option<crate::runtime_prompt::RuntimePrompt>,
    /// 用户全局规则
    pub global: Vec<InstructionSection>,
    /// 已按目录从浅到深排列的项目规则
    pub project: Vec<InstructionSection>,
    /// 当前角色规则
    pub role: Vec<InstructionSection>,
    /// 最后追加的可信规则
    pub append: Vec<InstructionSection>,
    /// 宿主技能目录；位于APPEND之后，只保存冻结目录，技能正文按需读取。
    pub skills: Vec<InstructionSection>,
}
/// 单次上下文的硬预算与输出预留，不持有可变会话或模型配额
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextBuilder {
    /// 模型总上下文容量，单位为所注入 tokenizer 的 token
    pub limit: usize,
    /// 生成输出预留，不算入可用输入预算
    pub output_reserve: usize,
    /// 额外输入安全余量
    pub margin: usize,
}

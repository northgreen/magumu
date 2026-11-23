//! 指令快照拼装接点。文件发现/信任/热重载属于宿主；本模块不读取磁盘。
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 调用方传入已校验的不可变正文，来源只用于审计，不构成能力授予。
#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.prompt_instruction_section", version = 1)]
pub struct InstructionSection {
    /// 审计来源标签，不是授权凭据
    pub source: String,
    /// 来源正文摘要值
    pub digest: String,
    /// 已冻结的可信指令正文
    pub text: String,
}

/// 固定宿主→全局→浅到深项目→角色→APPEND；不会混入task/mail/history。
#[derive(Clone, Debug, Default, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.prompt_instructions", version = 1)]
pub struct PromptInstructions {
    /// 所有片段共同冻结的发布代次
    pub generation: u64,
    /// 最高优先级宿主协议
    pub host: Vec<InstructionSection>,
    /// 用户全局规则
    pub global: Vec<InstructionSection>,
    /// 已按目录从浅到深排列的项目规则
    pub project: Vec<InstructionSection>,
    /// 当前角色规则
    pub role: Vec<InstructionSection>,
    /// 最后追加的可信规则
    pub append: Vec<InstructionSection>,
}

impl PromptInstructions {
    /// 返回可直接传入Context Projection.system的冻结正文，不访问最新配置。
    pub fn assemble(&self) -> String {
        [
            &self.host,
            &self.global,
            &self.project,
            &self.role,
            &self.append,
        ]
        .into_iter()
        .flat_map(|sections| sections.iter())
        .map(|section| section.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
    }

    /// 不返回正文，便于请求/诊断记录来源而不泄漏指令全文。
    pub fn sources(&self) -> Vec<(String, String)> {
        [
            &self.host,
            &self.global,
            &self.project,
            &self.role,
            &self.append,
        ]
        .into_iter()
        .flat_map(|sections| sections.iter())
        .map(|section| (section.source.clone(), section.digest.clone()))
        .collect()
    }
}

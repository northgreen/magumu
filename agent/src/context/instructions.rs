//! 指令快照拼装接点。文件发现/信任/热重载属于宿主；本模块不读取磁盘。
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 调用方传入已校验的不可变正文，来源只用于审计，不构成能力授予。
#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.prompt_instruction_section", version = 1)]
pub struct InstructionSection {
    pub source: String,
    pub digest: String,
    pub text: String,
}

/// 固定宿主→全局→浅到深项目→角色→APPEND；不会混入task/mail/history。
#[derive(Clone, Debug, Default, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.prompt_instructions", version = 1)]
pub struct PromptInstructions {
    pub generation: u64,
    pub host: Vec<InstructionSection>,
    pub global: Vec<InstructionSection>,
    pub project: Vec<InstructionSection>,
    pub role: Vec<InstructionSection>,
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

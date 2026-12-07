//! 指令来源的语言无关快照。文件发现属于 app；上下文只消费冻结值，不访问磁盘。
use crate::PromptInstructionsExt;
pub use magumu_session_api::instructions::{
    InstructionInventory, InstructionScope, InstructionSnapshot,
    InstructionSource,
};
use sha2::{Digest, Sha256};

/// 为宿主已冻结的指令正文计算统一内容摘要。
pub fn text_digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

impl InstructionSnapshotExt for InstructionSnapshot {
    /// 统一使用上下文的分层指令组装器，来源和正文来自同一个冻结快照。
    fn prompt_for_role(&self, role: &str) -> crate::PromptInstructions {
        let mut prompt = crate::PromptInstructions::interactive(role);
        self.apply_to(&mut prompt);
        prompt
    }
    /// 只替换来源服务拥有的层；公共规范、角色与Skills由各自所有者冻结。
    fn apply_to(&self, prompt: &mut crate::PromptInstructions) {
        prompt.generation = self.generation;
        prompt.global.clear();
        prompt.project.clear();
        prompt.append.clear();
        for section in &self.sections {
            let entry = crate::InstructionSection {
                source: section.source.path.clone(),
                digest: section.source.digest.clone(),
                text: format!(
                    "[{} instructions]\n{}",
                    section.source.scope, section.text
                ),
            };
            match section.source.scope.as_str() {
                "append" => prompt.append.push(entry),
                "global" => prompt.global.push(entry),
                _ => prompt.project.push(entry),
            }
        }
    }
    /// 公共规范由分层组装器放在最前；task/mail/history保持user/data。
    /// 返回值归本次请求拥有，发布新代次不能修改已有 RequestRecord。
    fn system_for_role(&self, role: &str) -> String {
        self.prompt_for_role(role).assemble()
    }
    /// 公开来源查询不默认暴露正文；可信上下文消费者才取完整快照。
    fn inventory(&self) -> InstructionInventory {
        InstructionInventory {
            generation: self.generation,
            digest: self.digest.clone(),
            sources: crate::PromptInstructions::interactive("")
                .host_inventory()
                .into_iter()
                .chain(self.sources.clone())
                .collect(),
        }
    }

    /// 实际请求按正文层序报告来源，同时保留来源服务的信任与缺失观测。
    fn inventory_for_prompt(
        &self,
        prompt: &crate::PromptInstructions,
    ) -> InstructionInventory {
        let mut inventory = prompt.inventory();
        for source in &mut inventory.sources {
            if let Some(original) =
                self.sources.iter().find(|item| item.path == source.path)
            {
                *source = original.clone();
            }
        }
        let included: std::collections::BTreeSet<_> = inventory
            .sources
            .iter()
            .map(|source| source.path.clone())
            .collect();
        inventory.sources.extend(
            self.sources
                .iter()
                .filter(|source| !included.contains(&source.path))
                .cloned(),
        );
        inventory
    }
}

/// 冻结指令快照的组装与来源清单算法。
pub trait InstructionSnapshotExt {
    /// 冻结指令算法。
    fn prompt_for_role(&self, role: &str) -> crate::PromptInstructions;
    /// 冻结指令算法。
    fn apply_to(&self, prompt: &mut crate::PromptInstructions);
    /// 冻结指令算法。
    fn system_for_role(&self, role: &str) -> String;
    /// 冻结指令算法。
    fn inventory(&self) -> InstructionInventory;
    /// 冻结指令算法。
    fn inventory_for_prompt(
        &self,
        prompt: &crate::PromptInstructions,
    ) -> InstructionInventory;
}

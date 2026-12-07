//! 冻结指令的分层组装算法。
use crate::runtime_prompt::RuntimePromptExt;
use crate::{InstructionSection, PromptInstructions};
impl PromptInstructionsExt for PromptInstructions {
    fn for_role(role: &magumu_session_api::Role) -> Self {
        let mut prompt = Self::interactive(&role.system_prompt);
        prompt.role[0].source = role.system_prompt_file.as_ref().map_or_else(
            || format!("role:{}", role.name),
            |path| path.display().to_string(),
        );
        prompt
    }
    /// 以角色正文创建交互规则；公共规范固定，授权由冻结工具目录表达。
    fn interactive(role: &str) -> Self {
        Self {
            host: super::runtime_rules::runtime_sections(),
            role: vec![InstructionSection {
                source: "role:provided".into(),
                digest: crate::instructions::text_digest(role),
                text: format!("[role instructions]\n{role}"),
            }],
            ..Self::default()
        }
    }

    /// 用实际请求目标绑定稳定模型层及尾部元数据。
    fn bind_runtime(&mut self, runtime: crate::runtime_prompt::RuntimePrompt) {
        self.model = runtime
            .model
            .as_deref()
            .and_then(crate::runtime_prompt::model_section)
            .into_iter()
            .collect();
        self.runtime = Some(runtime);
    }

    /// 正常生成、检视和外部执行共用实时槽位渲染器。
    fn render_runtime(&self, execution: &str) -> String {
        self.runtime.as_ref().map_or_else(
            || execution.to_owned(),
            |runtime| runtime.render(execution),
        )
    }

    /// 公共层的来源观测；嵌入标识不是磁盘文件路径。
    fn host_inventory(&self) -> Vec<crate::instructions::InstructionSource> {
        self.section_inventory("runtime", &self.host)
    }

    /// 正文与来源共用唯一稳定层序，实时槽位由单独渲染器处理。
    fn layers(&self) -> [(&str, &[InstructionSection]); 7] {
        [
            ("runtime", &self.host),
            ("model", &self.model),
            ("global", &self.global),
            ("project", &self.project),
            ("role", &self.role),
            ("append", &self.append),
            ("skills", &self.skills),
        ]
    }

    /// 冻结来源清单与正文保持同一次组装，不包含代次字符串。
    fn inventory(&self) -> crate::instructions::InstructionInventory {
        let mut sources: Vec<_> = self
            .layers()
            .into_iter()
            .flat_map(|(scope, sections)| {
                self.section_inventory(scope, sections)
            })
            .collect();
        if self.runtime.is_some() {
            let template = crate::runtime_prompt::TEMPLATE;
            sources.push(crate::instructions::InstructionSource {
                path: "embedded:agent/prompts/runtime-context.md".into(),
                canonical_path: None,
                scope: "runtime_data".into(),
                status: "embedded".into(),
                digest: crate::instructions::text_digest(template),
                bytes: template.len() as u64,
            });
        }
        let identity = sources
            .iter()
            .map(|source| source.digest.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        crate::instructions::InstructionInventory {
            generation: self.generation,
            digest: crate::instructions::text_digest(&identity),
            sources,
        }
    }

    fn section_inventory(
        &self,
        scope: &str,
        sections: &[InstructionSection],
    ) -> Vec<crate::instructions::InstructionSource> {
        sections
            .iter()
            .map(|section| crate::instructions::InstructionSource {
                path: section.source.clone(),
                canonical_path: None,
                scope: scope.into(),
                status: "frozen".into(),
                digest: section.digest.clone(),
                bytes: section.text.len() as u64,
            })
            .collect()
    }
    /// 将Context Projection.system中的冻结分层值拼装为模型正文。
    fn assemble(&self) -> String {
        self.layers()
            .into_iter()
            .flat_map(|(_, sections)| sections.iter())
            .map(|section| section.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// 不返回正文，便于请求/诊断记录来源而不泄漏指令全文。
    fn sources(&self) -> Vec<(String, String)> {
        self.layers()
            .into_iter()
            .flat_map(|(_, sections)| sections.iter())
            .map(|section| (section.source.clone(), section.digest.clone()))
            .collect()
    }
}

/// 冻结指令的正文及来源算法。
pub trait PromptInstructionsExt {
    /// 从冻结角色数据构造角色层并保留原始来源。
    fn for_role(role: &magumu_session_api::Role) -> Self;
    /// 分层指令算法。
    fn interactive(role: &str) -> Self;
    /// 分层指令算法。
    fn bind_runtime(&mut self, runtime: crate::runtime_prompt::RuntimePrompt);
    /// 分层指令算法。
    fn render_runtime(&self, execution: &str) -> String;
    /// 分层指令算法。
    fn host_inventory(&self) -> Vec<crate::instructions::InstructionSource>;
    /// 分层指令算法。
    fn layers(&self) -> [(&str, &[InstructionSection]); 7];
    /// 分层指令算法。
    fn inventory(&self) -> crate::instructions::InstructionInventory;
    /// 分层指令算法。
    fn section_inventory(
        &self,
        scope: &str,
        sections: &[InstructionSection],
    ) -> Vec<crate::instructions::InstructionSource>;
    /// 分层指令算法。
    fn assemble(&self) -> String;
    /// 分层指令算法。
    fn sources(&self) -> Vec<(String, String)>;
}
